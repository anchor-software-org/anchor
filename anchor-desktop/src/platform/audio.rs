//! Bidirectional PipeWire audio streaming (`org.anchor.audio@1`).
//!
//! - `PHONE_TO_DESKTOP` ("Phone as Microphone"): receives `FRAME_KIND_AUDIO`
//!   datagrams (Opus or PCM S16LE) over a demuxed QUIC datagram flow and feeds
//!   them into a PipeWire `Audio/Source` virtual microphone (`anchor_mic`).
//! - `DESKTOP_TO_PHONE` ("Desktop Audio to Phone"): captures desktop output
//!   via PipeWire monitor loopback (`PipeWireAudioCapture`), encodes to Opus
//!   (falling back cleanly to PCM S16LE), and streams `FRAME_KIND_AUDIO`
//!   datagrams to the selected peer.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anchor_core::{AnchorCore, AudioCodecChoice, AudioState, open_peer_capability};
use anchor_pipewire::{AudioConfig, AudioSampleFormat, PipeWireAudioCapture, PipeWireAudioSink};
use anchor_sdk::{
    LinkPreference, PeerEvent, PeerId, Session, SessionEvent, audio, v2,
    video_frame::{
        self, FLAG_AUDIO_OPUS, FLAG_AUDIO_PCM_S16LE, FRAME_KIND_AUDIO, FrameHeader, Reassembler,
    },
};
use ffmpeg_next as ffmpeg;
use tokio::{runtime::Handle as TokioHandle, sync::broadcast, task::JoinHandle};

const SAMPLE_RATE_HZ: u32 = 48_000;
const FRAME_DURATION_MS: u32 = 20;
const MIC_CHANNELS: u32 = 1;
const DESKTOP_CHANNELS: u32 = 2;

struct ActiveMicFlow {
    flow_id: u64,
    task: JoinHandle<()>,
}

struct ActiveDesktopSend {
    peer: PeerId,
    cap_session_id: u64,
    flow_id: u64,
    stop: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

/// Spawn the bidirectional audio bridge and control dispatcher.
pub fn spawn(core: AnchorCore, rt: TokioHandle) {
    let _ = ffmpeg::init();
    rt.spawn(run_audio_bridge(core));
}

async fn run_audio_bridge(core: AnchorCore) {
    let mut events = core.peers.subscribe();
    let mut audio_watch = core.audio.watch();
    let mut last_state = audio_watch.borrow().clone();

    let mut audio_caps: HashMap<PeerId, u64> = HashMap::new();
    let mut mic_flows: HashMap<PeerId, ActiveMicFlow> = HashMap::new();
    let mut mic_sink: Option<Arc<PipeWireAudioSink>> = None;
    let mut desktop_send: Option<ActiveDesktopSend> = None;

    loop {
        tokio::select! {
            ev = events.recv() => {
                match ev {
                    Ok(PeerEvent::Disconnected { peer, .. }) => {
                        audio_caps.remove(&peer);
                        if let Some(flow) = mic_flows.remove(&peer) {
                            flow.task.abort();
                        }
                        if core.audio.state().mic_source_peer == Some(peer) {
                            core.audio.set_mic_source_peer(None);
                            mic_sink = None;
                        }
                        if let Some(active) = desktop_send.take() {
                            if active.peer == peer {
                                active.stop.store(true, Ordering::Release);
                                active.task.abort();
                                core.audio.set_desktop_target_peer(None);
                            } else {
                                desktop_send = Some(active);
                            }
                        }
                    }
                    Ok(PeerEvent::SessionEvent { peer, event, .. }) => {
                        match event {
                            SessionEvent::CapabilityOpenRequested {
                                capability_session_id,
                                capability_name,
                                capability_major,
                                ..
                            } if capability_name == audio::CAPABILITY_NAME
                                && capability_major == audio::CAPABILITY_MAJOR =>
                            {
                                audio_caps.insert(peer, capability_session_id);
                            }
                            SessionEvent::CapabilityOpened {
                                capability_session_id,
                                ..
                            } => {
                                // Tracked on open_peer_capability return as well.
                                audio_caps.entry(peer).or_insert(capability_session_id);
                            }
                            SessionEvent::CapabilityClosed {
                                capability_session_id,
                                ..
                            } => {
                                if audio_caps.get(&peer) == Some(&capability_session_id) {
                                    audio_caps.remove(&peer);
                                }
                            }
                            SessionEvent::DatagramFlowOpenRequested {
                                capability_session_id,
                                flow_id,
                                payload_type_url,
                                ..
                            } if payload_type_url == audio::FRAME_TYPE_URL => {
                                audio_caps.insert(peer, capability_session_id);
                                if let Some(prev) = mic_flows.remove(&peer) {
                                    prev.task.abort();
                                }
                                let sink = ensure_mic_sink(&mut mic_sink, &core);
                                if let Ok(Some((_, session))) =
                                    core.peers.session_for(peer, LinkPreference::QuicOnly).await
                                {
                                    let task = tokio::spawn(run_mic_datagram_receiver(
                                        peer,
                                        session,
                                        capability_session_id,
                                        flow_id,
                                        core.audio.watch(),
                                        sink,
                                        core.clone(),
                                    ));
                                    mic_flows.insert(peer, ActiveMicFlow { flow_id, task });
                                    // A phone can start capture from its own microphone button.
                                    if core.audio.state().mic_source_peer.is_none() {
                                        core.audio.set_mic_source_peer(Some(peer));
                                        core.audio.set_mic_status("Starting…");
                                    }
                                }
                            }
                            SessionEvent::DatagramFlowClosed { flow_id } => {
                                if let Some(existing) = mic_flows.get(&peer)
                                    && existing.flow_id == flow_id
                                    && let Some(flow) = mic_flows.remove(&peer)
                                {
                                    flow.task.abort();
                                    if core.audio.state().mic_source_peer == Some(peer) {
                                        core.audio.set_mic_status("Stopped");
                                    }
                                }
                            }
                            SessionEvent::CapabilityRecord {
                                capability_session_id,
                                type_url,
                                payload,
                            } => {
                                if type_url == audio::STATUS_TYPE_URL
                                    && let Ok(status) = audio::decode_status(&payload)
                                {
                                    let label = status_label(status.state, &status.error_message);
                                    if status.direction == audio::AudioDirection::PhoneToDesktop as i32
                                        && core.audio.state().mic_source_peer == Some(peer)
                                    {
                                        if status.state == audio::AudioStreamState::Failed as i32
                                            || status.state == audio::AudioStreamState::Stopped as i32
                                        {
                                            core.audio.set_mic_source_peer(None);
                                        }
                                        core.audio.set_mic_status(label);
                                    } else if status.direction == audio::AudioDirection::DesktopToPhone as i32 {
                                        core.audio.set_desktop_status(label);
                                    }
                                } else if type_url == audio::START_TYPE_URL
                                    && let Ok(start) = audio::decode_start(&payload)
                                {
                                    audio_caps.insert(peer, capability_session_id);
                                    if start.direction == audio::AudioDirection::DesktopToPhone as i32 {
                                        core.audio.set_desktop_codec(AudioCodecChoice::from_proto(start.codec));
                                        core.audio.set_desktop_target_peer(Some(peer));
                                    } else if start.direction == audio::AudioDirection::PhoneToDesktop as i32 {
                                        ensure_mic_sink(&mut mic_sink, &core);
                                        core.audio.set_mic_source_peer(Some(peer));
                                        core.audio.set_mic_status("Streaming");
                                    }
                                } else if type_url == audio::STOP_TYPE_URL
                                    && let Ok(stop) = audio::decode_stop(&payload)
                                {
                                    if stop.direction == audio::AudioDirection::DesktopToPhone as i32
                                        && core.audio.state().desktop_target_peer == Some(peer)
                                    {
                                        core.audio.set_desktop_target_peer(None);
                                    } else if stop.direction == audio::AudioDirection::PhoneToDesktop as i32
                                        && core.audio.state().mic_source_peer == Some(peer)
                                    {
                                        core.audio.set_mic_source_peer(None);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
            changed = audio_watch.changed() => {
                if changed.is_err() {
                    break;
                }
                let next = audio_watch.borrow().clone();

                // ── PHONE_TO_DESKTOP transitions ──
                if last_state.mic_source_peer != next.mic_source_peer {
                    if let Some(old_peer) = last_state.mic_source_peer {
                        send_audio_control(
                            &core,
                            &mut audio_caps,
                            old_peer,
                            audio::AudioControl {
                                kind: v2::capabilities::audio::audio_control::Kind::Stop as i32,
                                direction: audio::AudioDirection::PhoneToDesktop as i32,
                                ..Default::default()
                            },
                        )
                        .await;
                        if let Some(flow) = mic_flows.remove(&old_peer) {
                            flow.task.abort();
                        }
                    }
                    if let Some(new_peer) = next.mic_source_peer {
                        let sink = ensure_mic_sink(&mut mic_sink, &core);
                        if sink.is_none() {
                            core.audio.set_mic_status("PipeWire unavailable");
                        } else if !mic_flows.contains_key(&new_peer) {
                            core.audio.set_mic_status("Starting…");
                            send_audio_control(
                                &core,
                                &mut audio_caps,
                                new_peer,
                                audio::AudioControl {
                                    kind: v2::capabilities::audio::audio_control::Kind::Start as i32,
                                    direction: audio::AudioDirection::PhoneToDesktop as i32,
                                    muted: next.mic_muted,
                                    aec_enabled: next.mic_aec_enabled,
                                    gain: 1.0,
                                    codec: next.mic_codec.to_proto(),
                                    sample_rate_hz: next.mic_sample_rate_hz,
                                    channels: next.mic_channels,
                                    target_bitrate_kbps: next.mic_bitrate_kbps,
                                },
                            )
                            .await;
                        }
                    } else {
                        mic_sink = None;
                    }
                } else if let Some(peer) = next.mic_source_peer {
                    if last_state.mic_muted != next.mic_muted {
                        send_audio_control(
                            &core,
                            &mut audio_caps,
                            peer,
                            audio::AudioControl {
                                kind: v2::capabilities::audio::audio_control::Kind::SetMute as i32,
                                direction: audio::AudioDirection::PhoneToDesktop as i32,
                                muted: next.mic_muted,
                                ..Default::default()
                            },
                        )
                        .await;
                    }
                    if last_state.mic_aec_enabled != next.mic_aec_enabled {
                        send_audio_control(
                            &core,
                            &mut audio_caps,
                            peer,
                            audio::AudioControl {
                                kind: v2::capabilities::audio::audio_control::Kind::SetAec as i32,
                                direction: audio::AudioDirection::PhoneToDesktop as i32,
                                aec_enabled: next.mic_aec_enabled,
                                ..Default::default()
                            },
                        )
                        .await;
                    }
                }

                // ── DESKTOP_TO_PHONE transitions ──
                let desktop_restart = last_state.desktop_target_peer != next.desktop_target_peer
                    || (next.desktop_target_peer.is_some()
                        && last_state.desktop_codec != next.desktop_codec);
                if desktop_restart {
                    if let Some(active) = desktop_send.take() {
                        stop_desktop_sender(&core, active).await;
                    }
                    if let Some(target_peer) = next.desktop_target_peer {
                        core.audio.set_desktop_status("Starting…");
                        match start_desktop_sender(&core, &mut audio_caps, target_peer, &next).await {
                            Ok(active) => {
                                desktop_send = Some(active);
                                core.audio.set_desktop_status("Streaming");
                            }
                            Err(err) => {
                                core.system.push_log(format!("audio: desktop capture failed: {err}"));
                                core.audio.set_desktop_status(format!("Error: {err}"));
                                core.audio.set_desktop_target_peer(None);
                            }
                        }
                    }
                }

                last_state = next;
            }
        }
    }

    for (_, flow) in mic_flows {
        flow.task.abort();
    }
    if let Some(active) = desktop_send {
        active.stop.store(true, Ordering::Release);
        active.task.abort();
    }
}

fn ensure_mic_sink(
    slot: &mut Option<Arc<PipeWireAudioSink>>,
    core: &AnchorCore,
) -> Option<Arc<PipeWireAudioSink>> {
    if let Some(sink) = slot {
        return Some(Arc::clone(sink));
    }
    let cfg = AudioConfig {
        format: AudioSampleFormat::S16Le,
        sample_rate: SAMPLE_RATE_HZ,
        channels: MIC_CHANNELS,
    };
    match PipeWireAudioSink::new(cfg) {
        Ok(sink) => {
            core.system
                .push_log("audio: virtual microphone 'Anchor Microphone' created via PipeWire");
            let arc = Arc::new(sink);
            *slot = Some(Arc::clone(&arc));
            Some(arc)
        }
        Err(err) => {
            core.system
                .push_log(format!("audio: failed to create PipeWire virtual mic: {err}"));
            None
        }
    }
}

async fn ensure_audio_capability(
    core: &AnchorCore,
    audio_caps: &mut HashMap<PeerId, u64>,
    peer: PeerId,
) -> Result<(Session, u64), String> {
    if let Some(&cap_id) = audio_caps.get(&peer)
        && let Ok(Some((_, session))) = core.peers.session_for(peer, LinkPreference::QuicOnly).await
    {
        return Ok((session, cap_id));
    }
    let endpoint_id = if let Ok(Some((_, session))) =
        core.peers.session_for(peer, LinkPreference::QuicOnly).await
    {
        session
            .peer()
            .find_capability(None, audio::CAPABILITY_NAME, audio::CAPABILITY_MAJOR)
            .map(|(ep, _)| ep.to_string())
            .unwrap_or_else(|| audio::ENDPOINT_ID.to_string())
    } else {
        audio::ENDPOINT_ID.to_string()
    };
    let (session, cap_id) = open_peer_capability(
        &core.peers,
        peer,
        &endpoint_id,
        audio::CAPABILITY_NAME,
        audio::CAPABILITY_MAJOR,
    )
    .await
    .map_err(|e| format!("open audio capability: {e}"))?;
    audio_caps.insert(peer, cap_id);
    Ok((session, cap_id))
}

async fn send_audio_control(
    core: &AnchorCore,
    audio_caps: &mut HashMap<PeerId, u64>,
    peer: PeerId,
    control: audio::AudioControl,
) {
    match ensure_audio_capability(core, audio_caps, peer).await {
        Ok((session, cap_id)) => {
            let payload = audio::encode_control(control);
            if let Err(err) = session
                .send_record(cap_id, audio::CONTROL_TYPE_URL, payload)
                .await
            {
                log::warn!("[audio] failed to send AudioControl: {err}");
            }
        }
        Err(err) => {
            log::warn!(
                "[audio] cannot reach peer {:02x}{:02x}…: {err}",
                peer.0[0],
                peer.0[1]
            );
        }
    }
}

async fn run_mic_datagram_receiver(
    peer: PeerId,
    session: Session,
    capability_session_id: u64,
    flow_id: u64,
    audio_watch: tokio::sync::watch::Receiver<AudioState>,
    sink: Option<Arc<PipeWireAudioSink>>,
    core: AnchorCore,
) {
    let mut reassembler = Reassembler::default();
    let mut opus_decoder: Option<OpusDecoder> = None;
    let mut frames_received: u64 = 0;

    loop {
        let datagram = match session.recv_datagram_for_flow(flow_id).await {
            Ok(d) => d,
            Err(err) => {
                log::info!(
                    "[audio] mic datagram receiver ended for {:02x}{:02x}…: {err}",
                    peer.0[0],
                    peer.0[1]
                );
                break;
            }
        };

        let flags = FrameHeader::decode(&datagram)
            .ok()
            .map(|(h, _)| h.flags)
            .unwrap_or(0);
        let Some(frame) = reassembler.add_datagram(
            &datagram,
            FRAME_KIND_AUDIO,
            capability_session_id,
            flow_id,
        ) else {
            continue;
        };

        let state = audio_watch.borrow().clone();
        if state.mic_source_peer != Some(peer) {
            continue;
        }
        if frames_received == 0 {
            core.audio.set_mic_status("Streaming");
        }
        frames_received += 1;

        if state.mic_muted {
            continue;
        }

        let Some(ref sink) = sink else {
            continue;
        };

        let pcm = if flags & FLAG_AUDIO_OPUS != 0 {
            if opus_decoder.is_none() {
                opus_decoder = OpusDecoder::new(SAMPLE_RATE_HZ, MIC_CHANNELS);
            }
            match opus_decoder.as_mut().and_then(|dec| dec.decode(&frame)) {
                Some(pcm) => pcm,
                None => continue,
            }
        } else {
            // FLAG_AUDIO_PCM_S16LE (or untagged raw PCM)
            frame
        };

        sink.push_pcm(&pcm);
    }
}

async fn start_desktop_sender(
    core: &AnchorCore,
    audio_caps: &mut HashMap<PeerId, u64>,
    peer: PeerId,
    state: &AudioState,
) -> Result<ActiveDesktopSend, String> {
    let (session, cap_id) = ensure_audio_capability(core, audio_caps, peer).await?;
    let (_req, flow_id) = session
        .request_datagram_flow_open(cap_id, audio::FRAME_TYPE_URL)
        .await
        .map_err(|e| format!("open audio datagram flow: {e}"))?;

    let use_opus = state.desktop_codec == AudioCodecChoice::Opus;
    let opus_encoder = if use_opus {
        OpusEncoder::new(SAMPLE_RATE_HZ, DESKTOP_CHANNELS, state.desktop_bitrate_kbps)
    } else {
        None
    };
    let effective_codec = if opus_encoder.is_some() {
        audio::AudioCodec::Opus
    } else {
        audio::AudioCodec::PcmS16le
    };

    let start_payload = audio::encode_start(audio::AudioStart {
        direction: audio::AudioDirection::DesktopToPhone as i32,
        codec: effective_codec as i32,
        sample_rate_hz: SAMPLE_RATE_HZ,
        channels: DESKTOP_CHANNELS,
        frame_duration_ms: FRAME_DURATION_MS,
        target_bitrate_kbps: state.desktop_bitrate_kbps,
        aec_enabled: false,
        target_node: String::new(),
    });
    session
        .send_record(cap_id, audio::START_TYPE_URL, start_payload)
        .await
        .map_err(|e| format!("send AudioStart: {e}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let audio_watch = core.audio.watch();
    let send_session = session.clone();

    let task = tokio::task::spawn_blocking(move || {
        let cfg = AudioConfig {
            format: AudioSampleFormat::S16Le,
            sample_rate: SAMPLE_RATE_HZ,
            channels: DESKTOP_CHANNELS,
        };
        let mut capture = match PipeWireAudioCapture::new(cfg, None) {
            Ok(c) => c,
            Err(err) => {
                log::warn!("[audio] PipeWireAudioCapture failed: {err}");
                return;
            }
        };
        let mut encoder = opus_encoder;
        let frame_bytes = (SAMPLE_RATE_HZ as usize * FRAME_DURATION_MS as usize / 1000)
            * cfg.bytes_per_frame();
        let mut accum = Vec::with_capacity(frame_bytes * 2);
        let mut seq: u64 = 0;

        while !stop_flag.load(Ordering::Relaxed) {
            match capture.next_chunk(Duration::from_millis(100)) {
                Ok(chunk) => {
                    accum.extend_from_slice(&chunk.data);
                    while accum.len() >= frame_bytes {
                        let raw: Vec<u8> = accum.drain(..frame_bytes).collect();
                        if audio_watch.borrow().desktop_muted {
                            continue;
                        }
                        let (flags, payload) = if let Some(enc) = encoder.as_mut() {
                            match enc.encode(&raw) {
                                Some(encoded) => (FLAG_AUDIO_OPUS, encoded),
                                None => (FLAG_AUDIO_PCM_S16LE, raw),
                            }
                        } else {
                            (FLAG_AUDIO_PCM_S16LE, raw)
                        };
                        let pts_us = seq * (FRAME_DURATION_MS as u64 * 1000);
                        if let Ok(packets) = video_frame::fragment_frame_with_flags(
                            FRAME_KIND_AUDIO,
                            flags,
                            cap_id,
                            flow_id,
                            seq,
                            pts_us,
                            1,
                            &payload,
                        ) && let Err(err) = send_session.send_datagrams(&packets)
                        {
                            log::debug!("[audio] desktop send_datagrams dropped: {err}");
                        }
                        seq = seq.wrapping_add(1);
                    }
                }
                Err(err) if err.contains("timed out") => continue,
                Err(err) => {
                    log::warn!("[audio] PipeWireAudioCapture error: {err}");
                    break;
                }
            }
        }
    });

    Ok(ActiveDesktopSend {
        peer,
        cap_session_id: cap_id,
        flow_id,
        stop,
        task,
    })
}

async fn stop_desktop_sender(core: &AnchorCore, active: ActiveDesktopSend) {
    active.stop.store(true, Ordering::Release);
    active.task.abort();
    if let Ok(Some((_, session))) = core
        .peers
        .session_for(active.peer, LinkPreference::QuicOnly)
        .await
    {
        let stop_payload = audio::encode_stop(audio::AudioStop {
            direction: audio::AudioDirection::DesktopToPhone as i32,
        });
        let _ = session
            .send_record(active.cap_session_id, audio::STOP_TYPE_URL, stop_payload)
            .await;
        let _ = session.close_datagram_flow(active.flow_id).await;
    }
}

fn status_label(state: i32, error_message: &str) -> String {
    if state == audio::AudioStreamState::Streaming as i32 {
        "Streaming".into()
    } else if state == audio::AudioStreamState::Starting as i32 {
        if error_message.is_empty() {
            "Starting…".into()
        } else {
            error_message.into()
        }
    } else if state == audio::AudioStreamState::Failed as i32 {
        if error_message.is_empty() {
            "Failed".into()
        } else {
            format!("Failed: {error_message}")
        }
    } else {
        "Stopped".into()
    }
}

// ── Optional FFmpeg Opus codec wrappers (clean fallback to PCM S16LE) ───────

struct OpusDecoder {
    decoder: ffmpeg::decoder::Audio,
}

impl OpusDecoder {
    fn new(sample_rate: u32, channels: u32) -> Option<Self> {
        let codec = ffmpeg::decoder::find(ffmpeg::codec::Id::OPUS)?;
        let mut ctx = ffmpeg::codec::context::Context::new_with_codec(codec);
        unsafe {
            let ptr = ctx.as_mut_ptr();
            (*ptr).sample_rate = sample_rate as i32;
        }
        let mut audio_ctx = ctx.decoder().audio().ok()?;
        let layout = if channels <= 1 {
            ffmpeg::ChannelLayout::MONO
        } else {
            ffmpeg::ChannelLayout::STEREO
        };
        audio_ctx.set_channel_layout(layout);
        Some(Self { decoder: audio_ctx })
    }

    fn decode(&mut self, packet_bytes: &[u8]) -> Option<Vec<u8>> {
        let pkt = ffmpeg::Packet::copy(packet_bytes);
        self.decoder.send_packet(&pkt).ok()?;
        let mut frame = ffmpeg::frame::Audio::empty();
        let mut out = Vec::new();
        while self.decoder.receive_frame(&mut frame).is_ok() {
            extract_s16le_interleaved(&frame, &mut out);
        }
        (!out.is_empty()).then_some(out)
    }
}

struct OpusEncoder {
    encoder: ffmpeg::encoder::Audio,
    sample_format: ffmpeg::format::Sample,
    channels: usize,
    pts: i64,
}

impl OpusEncoder {
    fn new(sample_rate: u32, channels: u32, bitrate_kbps: u32) -> Option<Self> {
        let codec = ffmpeg::encoder::find_by_name("libopus")
            .or_else(|| ffmpeg::encoder::find(ffmpeg::codec::Id::OPUS))?;
        let audio_codec = codec.audio().ok()?;
        let sample_format = audio_codec
            .formats()?
            .find(|f| {
                matches!(
                    f,
                    ffmpeg::format::Sample::I16(ffmpeg::format::sample::Type::Packed)
                        | ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar)
                        | ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Packed)
                )
            })?;

        let ctx = ffmpeg::codec::context::Context::new_with_codec(codec);
        let mut enc = ctx.encoder().audio().ok()?;
        let layout = if channels <= 1 {
            ffmpeg::ChannelLayout::MONO
        } else {
            ffmpeg::ChannelLayout::STEREO
        };
        enc.set_rate(sample_rate as i32);
        enc.set_channel_layout(layout);
        enc.set_format(sample_format);
        enc.set_bit_rate((bitrate_kbps as usize).max(16) * 1000);
        let encoder = enc.open_as(codec).ok()?;
        Some(Self {
            encoder,
            sample_format,
            channels: channels as usize,
            pts: 0,
        })
    }

    fn encode(&mut self, pcm_s16le: &[u8]) -> Option<Vec<u8>> {
        let frame_bytes = self.channels * 2;
        if frame_bytes == 0 || pcm_s16le.len() < frame_bytes {
            return None;
        }
        let samples_per_ch = pcm_s16le.len() / frame_bytes;
        let layout = if self.channels <= 1 {
            ffmpeg::ChannelLayout::MONO
        } else {
            ffmpeg::ChannelLayout::STEREO
        };
        let mut frame = ffmpeg::frame::Audio::new(self.sample_format, samples_per_ch, layout);
        frame.set_rate(self.encoder.rate());
        frame.set_pts(Some(self.pts));
        self.pts += samples_per_ch as i64;

        match self.sample_format {
            ffmpeg::format::Sample::I16(ffmpeg::format::sample::Type::Packed) => {
                let dst = frame.data_mut(0);
                let n = pcm_s16le.len().min(dst.len());
                dst[..n].copy_from_slice(&pcm_s16le[..n]);
            }
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Packed) => {
                let dst = frame.plane_mut::<f32>(0);
                for (i, chunk) in pcm_s16le.chunks_exact(2).enumerate() {
                    if i < dst.len() {
                        let s = i16::from_le_bytes([chunk[0], chunk[1]]);
                        dst[i] = f32::from(s) / 32768.0;
                    }
                }
            }
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar) => {
                for ch in 0..self.channels {
                    let plane = frame.plane_mut::<f32>(ch);
                    for (i, sample_dst) in plane.iter_mut().take(samples_per_ch).enumerate() {
                        let off = (i * self.channels + ch) * 2;
                        let s = i16::from_le_bytes([pcm_s16le[off], pcm_s16le[off + 1]]);
                        *sample_dst = f32::from(s) / 32768.0;
                    }
                }
            }
            _ => return None,
        }

        self.encoder.send_frame(&frame).ok()?;
        let mut pkt = ffmpeg::Packet::empty();
        if self.encoder.receive_packet(&mut pkt).is_ok() {
            pkt.data().map(|d| d.to_vec())
        } else {
            None
        }
    }
}

fn f32_to_s16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

fn extract_s16le_interleaved(frame: &ffmpeg::frame::Audio, out: &mut Vec<u8>) {
    let samples = frame.samples();
    let channels = frame.channels() as usize;
    match frame.format() {
        ffmpeg::format::Sample::I16(ffmpeg::format::sample::Type::Packed) => {
            let bytes = samples * channels * 2;
            let src = frame.data(0);
            out.extend_from_slice(&src[..bytes.min(src.len())]);
        }
        ffmpeg::format::Sample::I16(ffmpeg::format::sample::Type::Planar) => {
            for i in 0..samples {
                for ch in 0..channels {
                    let plane = frame.plane::<i16>(ch);
                    if i < plane.len() {
                        out.extend_from_slice(&plane[i].to_le_bytes());
                    }
                }
            }
        }
        ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Packed) => {
            let src = frame.plane::<f32>(0);
            for &s in src.iter().take(samples * channels) {
                out.extend_from_slice(&f32_to_s16(s).to_le_bytes());
            }
        }
        ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Planar) => {
            for i in 0..samples {
                for ch in 0..channels {
                    let plane = frame.plane::<f32>(ch);
                    if i < plane.len() {
                        out.extend_from_slice(&f32_to_s16(plane[i]).to_le_bytes());
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32_to_s16_clamps_cleanly() {
        assert_eq!(f32_to_s16(0.0), 0);
        assert_eq!(f32_to_s16(1.5), 32767);
        assert_eq!(f32_to_s16(-1.5), -32767);
    }

    #[test]
    fn status_label_maps_states() {
        assert_eq!(
            status_label(audio::AudioStreamState::Streaming as i32, ""),
            "Streaming"
        );
        assert_eq!(
            status_label(audio::AudioStreamState::Failed as i32, "mic busy"),
            "Failed: mic busy"
        );
        assert_eq!(
            status_label(audio::AudioStreamState::Stopped as i32, ""),
            "Stopped"
        );
    }
}
