//! Stateless Wayland display capture + H.264 VAAPI/x264 encoder worker.
//!
//! `DisplayHandle` in `anchor-core` is the single source of truth for all
//! `org.anchor.screen` protocol state (`cap_session_id`, `flow_id`, start/stop,
//! output selection, keyframe requests). This module simply consumes
//! `DisplayStreamEvent` and runs the Wayland screencopy + VAAPI/x264 thread.

use std::{
    collections::HashMap,
    os::fd::AsRawFd,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anchor_core::{AnchorCore, CapabilityStatus, DesktopSettings, DisplayStreamEvent, StreamQuality};
use anchor_sdk::{
    PeerId,
    video_frame::{self, FLAG_CODEC_CONFIG, FLAG_KEYFRAME, FRAME_KIND_SCREEN},
};
use tokio::runtime::Handle as TokioHandle;

use crate::{
    anchorapp::settings::{EncodingSettings, settings},
    anchorwayland::{
        capture_backend::CaptureBackend,
        vaapi_encoder::{VaapiDeviceCtx, VaapiEncoder},
    },
    platform::capabilities::CaptureFactory,
};

enum StreamCtrl {
    Stop,
    ForceIdr,
    /// Same screen, new quality: keep capturing and start a new encoder.
    Retarget(Box<StreamTarget>),
}

/// Compute the target micro-pacing spread for `n` datagrams, capped at `max_spread`
/// so Wi-Fi AP queues aren't hit by 200 µs microbursts while never starving the
/// next 16.6 ms capture/encode cycle.
fn pacing_spread_for_datagrams(n: usize, max_spread: Duration) -> Duration {
    const PER_DGRAM_US: u64 = 180;
    if n <= 2 || max_spread.is_zero() {
        Duration::ZERO
    } else {
        Duration::from_micros((n as u64).saturating_mul(PER_DGRAM_US)).min(max_spread)
    }
}

/// Detect whether an Annex-B H.264 access unit contains an IDR slice (NAL type 5)
/// or SPS/PPS (NAL types 7/8).
fn h264_au_flags(au: &[u8]) -> u16 {
    let mut flags = 0u16;
    let mut i = 0;
    while i + 4 < au.len() {
        let start_len = if au[i] == 0 && au[i + 1] == 0 && au[i + 2] == 1 {
            3
        } else if au[i] == 0 && au[i + 1] == 0 && au[i + 2] == 0 && au[i + 3] == 1 {
            4
        } else {
            i += 1;
            continue;
        };
        if i + start_len < au.len() {
            let nal_type = au[i + start_len] & 0x1F;
            if nal_type == 5 {
                flags |= FLAG_KEYFRAME;
            } else if nal_type == 7 || nal_type == 8 {
                flags |= FLAG_CODEC_CONFIG;
            }
        }
        i += start_len;
    }
    flags
}

fn encoding_settings(user: &DesktopSettings) -> EncodingSettings {
    EncodingSettings {
        rate_control: user.rate_control.clone(),
        ..settings().encoding.clone()
    }
}

/// Frames per second and bits per second: what the device asked for, or the PC's settings.
fn stream_rates(user: &DesktopSettings, asked: StreamQuality) -> (u32, usize) {
    let fps = if asked.fps > 0 { asked.fps } else { user.encode_fps };
    let kbps = if asked.bitrate_kbps > 0 {
        asked.bitrate_kbps
    } else {
        user.encode_bitrate_mbps.saturating_mul(1_000)
    };
    (fps.clamp(15, 120), kbps.clamp(2_000, 60_000) as usize * 1_000)
}

/// Where a capture's frames go, and how they are encoded.
struct StreamTarget {
    session: anchor_sdk::Session,
    cap_session_id: u64,
    flow_id: u64,
    frames: anchor_core::FrameNumbers,
    quality: StreamQuality,
}

struct Worker {
    ctrl: mpsc::Sender<StreamCtrl>,
    output_name: String,
    quality: StreamQuality,
}

/// Spawn the display stream worker listening solely to `DisplayHandle::subscribe_stream_events()`.
pub fn spawn(core: AnchorCore, rt: TokioHandle, capture_factory: Option<CaptureFactory>) {
    crate::anchorapp::settings::init_settings();
    let rt_inner = rt.clone();
    rt.spawn(async move {
        let mut events = core.display.subscribe_stream_events();
        let mut workers: HashMap<PeerId, Worker> = HashMap::new();

        while let Ok(ev) = events.recv().await {
            match ev {
                DisplayStreamEvent::Start {
                    peer,
                    output_name,
                    session,
                    cap_session_id,
                    flow_id,
                    frames,
                    quality,
                } => {
                    let mut target = StreamTarget {
                        session,
                        cap_session_id,
                        flow_id,
                        frames,
                        quality,
                    };
                    // Capturing again can bring back the desktop's permission
                    // dialog, so a new quality only replaces the encoder.
                    if let Some(prev) = workers.get_mut(&peer)
                        && prev.output_name == output_name
                        && prev.quality != quality
                    {
                        match prev.ctrl.send(StreamCtrl::Retarget(Box::new(target))) {
                            Ok(()) => {
                                prev.quality = quality;
                                continue;
                            }
                            // Its worker has ended: start another.
                            Err(mpsc::SendError(StreamCtrl::Retarget(unsent))) => target = *unsent,
                            Err(_) => continue,
                        }
                    }
                    if let Some(prev) = workers.remove(&peer) {
                        let _ = prev.ctrl.send(StreamCtrl::Stop);
                    }
                    let Some(factory) = capture_factory.clone() else {
                        let reason = core
                            .system
                            .state()
                            .env
                            .screen_capture
                            .detail()
                            .unwrap_or("screen capture backend unavailable")
                            .to_string();
                        core.system
                            .push_log(format!("screen capture unavailable: {reason}"));
                        continue;
                    };
                    let (ctrl_tx, ctrl_rx) = mpsc::channel();
                    workers.insert(
                        peer,
                        Worker {
                            ctrl: ctrl_tx,
                            output_name: output_name.clone(),
                            quality,
                        },
                    );

                    let system = core.system.clone();
                    let display = core.display.clone();
                    let rt_clone = rt_inner.clone();
                    thread::Builder::new()
                        .name(format!("anchor-stream-{output_name}"))
                        .spawn(move || {
                            run_capture_and_stream(
                                peer,
                                display,
                                system,
                                rt_clone,
                                target,
                                output_name,
                                factory,
                                ctrl_rx,
                            );
                        })
                        .ok();
                }
                DisplayStreamEvent::ForceKeyframe { peer } => {
                    if let Some(worker) = workers.get(&peer) {
                        let _ = worker.ctrl.send(StreamCtrl::ForceIdr);
                    }
                }
                DisplayStreamEvent::Stop { peer } => {
                    if let Some(worker) = workers.remove(&peer) {
                        let _ = worker.ctrl.send(StreamCtrl::Stop);
                    }
                }
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn run_capture_and_stream(
    peer: PeerId,
    display: anchor_core::DisplayHandle,
    system: anchor_core::SystemHandle,
    rt: TokioHandle,
    mut target: StreamTarget,
    output_name: String,
    capture_factory: CaptureFactory,
    ctrl_rx: mpsc::Receiver<StreamCtrl>,
) {
    let mut backend: Box<dyn CaptureBackend> = capture_factory();
    if let Err(err) = backend.init() {
        system.push_log(format!("screen capture init failed: {err}"));
        if !err.contains("user cancelled") {
            system.update_environment(|env| {
                env.screen_capture = CapabilityStatus::unavailable(err.clone());
            });
        }
        return;
    }

    let outputs = backend.get_outputs();
    let out_idx = outputs
        .iter()
        .position(|o| o.name == output_name)
        .unwrap_or(0);
    let Some(target_out) = outputs.get(out_idx).cloned() else {
        system.push_log("screen capture: no Wayland outputs available");
        backend.shutdown();
        return;
    };

    system.push_log(format!(
        "streaming {} ({}x{}) over QUIC datagrams (flow={})",
        target_out.name, target_out.width, target_out.height, target.flow_id
    ));

    // `DisplayHandle` is the single source of truth for ScreenStatus updates.
    let _ = rt;

    let vaapi_ctx = VaapiDeviceCtx::try_new("auto");
    let mut encoder: Option<VaapiEncoder> = None;
    let mut enc_dims = (0u32, 0u32);
    let mut cpu_fallback = false;
    let started = Instant::now();
    let sys_settings = system.state().settings;
    let encoding = encoding_settings(&sys_settings);
    let (mut target_fps, mut target_bitrate) = stream_rates(&sys_settings, target.quality);
    let mut frame_interval = Duration::from_micros(1_000_000 / target_fps as u64);
    let pacing_spread = |frame_interval: Duration| {
        if sys_settings.batch_display_datagrams {
            Duration::ZERO
        } else {
            Duration::from_millis(8).min(frame_interval / 2)
        }
    };
    let mut max_pacing_spread = pacing_spread(frame_interval);
    let mut force_idr = true;
    let mut running = true;
    let mut stats_window_start = Instant::now();
    let mut stats_frames = 0u32;
    let mut stats_bytes = 0u64;
    let mut stats_total_us = 0u64;
    let mut stats_capture_us = 0u64;
    let mut stats_capture_max_us = 0u64;
    let mut stats_capture_errs = 0u32;
    let mut stats_encode_us = 0u64;
    let mut stats_encode_max_us = 0u64;
    let mut stats_send_us = 0u64;
    let mut stats_send_drops = 0u32;
    let mut stats_keyframes = 0u32;
    let mut stats_datagrams = 0u64;
    let mut prev_send_instant: Option<Instant> = None;
    let mut stats_ifi_max_us = 0u64;
    let mut prev_quic = target.session.quic_stats();

    let mut waiting: Option<StreamCtrl> = None;

    while running {
        while let Some(msg) = waiting.take().or_else(|| ctrl_rx.try_recv().ok()) {
            match msg {
                StreamCtrl::Stop => running = false,
                StreamCtrl::ForceIdr => force_idr = true,
                StreamCtrl::Retarget(next) => {
                    target = *next;
                    (target_fps, target_bitrate) = stream_rates(&sys_settings, target.quality);
                    frame_interval = Duration::from_micros(1_000_000 / target_fps as u64);
                    max_pacing_spread = pacing_spread(frame_interval);
                    encoder = None;
                }
            }
        }
        if !running {
            break;
        }
        let loop_start = Instant::now();
        let frame = match backend.capture_frame(out_idx) {
            Ok(f) => f,
            Err(err) => {
                stats_capture_errs += 1;
                system.push_log(format!("screencopy error: {err}"));
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        let capture_us = loop_start.elapsed().as_micros() as u64;

        let fourcc = frame.format.to_drm_fourcc();
        if encoder.is_none() || enc_dims != (frame.width, frame.height) {
            match VaapiEncoder::new_with_settings(
                vaapi_ctx.as_ref(),
                frame.width,
                frame.height,
                target_bitrate,
                target_fps,
                fourcc,
                &encoding,
            ) {
                Ok(enc) => {
                    encoder = Some(enc);
                    enc_dims = (frame.width, frame.height);
                    force_idr = true;
                }
                Err(err) => {
                    system.push_log(format!("H.264 encoder init failed: {err}"));
                    thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
        }

        let Some(enc) = encoder.as_mut() else {
            continue;
        };
        if std::mem::take(&mut force_idr) {
            enc.request_keyframe();
        }

        let encode_start = Instant::now();
        let encoded_au: Option<Vec<u8>> = if !cpu_fallback
            && let Some(dmabuf) = frame.dma_buf.as_ref()
        {
            match enc.encode_dmabuf(
                dmabuf.fd.as_raw_fd(),
                dmabuf.stride,
                dmabuf.offset,
                dmabuf.modifier.into(),
                fourcc,
            ) {
                Ok((au, _)) => Some(au),
                Err(err) => {
                    system.push_log(format!(
                        "DMA-BUF encode unavailable ({err}); switching to CPU capture"
                    ));
                    cpu_fallback = true;
                    let _ = backend.prefer_cpu_capture();
                    None
                }
            }
        } else {
            let pixels = frame
                .cpu_buffer
                .as_deref()
                .map(|b| b.as_slice())
                .or(frame.pixels.as_deref());
            pixels.and_then(|buf| {
                enc.encode_xbgr(buf, frame.stride as usize, fourcc)
                    .ok()
                    .map(|(packets, _)| packets.into_iter().flatten().collect())
            })
        };
        let encode_us = encode_start.elapsed().as_micros() as u64;

        if let Some(au) = encoded_au
            && !au.is_empty()
        {
            let Some(seq) = target.frames.next_frame() else {
                // Another stream took over. If it's this one with a new
                // quality, the message is on its way.
                match ctrl_rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(msg) => {
                        waiting = Some(msg);
                        continue;
                    }
                    Err(_) => break,
                }
            };
            let flags = h264_au_flags(&au);
            let is_idr = (flags & video_frame::FLAG_KEYFRAME) != 0;
            let pts_us = started.elapsed().as_micros() as u64;
            let send_start = Instant::now();
            if let Ok(datagrams) = video_frame::fragment_frame_with_parity(
                FRAME_KIND_SCREEN,
                flags,
                target.cap_session_id,
                target.flow_id,
                seq,
                pts_us,
                1,
                &au,
            ) {
                let dgram_count = datagrams.len() as u64;
                let spread = pacing_spread_for_datagrams(datagrams.len(), max_pacing_spread);
                let send_res = if spread.is_zero() {
                    target.session.send_datagrams(&datagrams)
                } else {
                    const SPIN_TAIL: Duration = Duration::from_micros(250);
                    let intervals = (datagrams.len() - 1) as u64;
                    let mut res = Ok(());
                    for (idx, pkt) in datagrams.into_iter().enumerate() {
                        if idx > 0 {
                            let target_us = spread.as_micros() as u64 * idx as u64 / intervals;
                            let target = send_start + Duration::from_micros(target_us);
                            let now = Instant::now();
                            if target > now {
                                let wait = target - now;
                                if wait > SPIN_TAIL {
                                    thread::sleep(wait - SPIN_TAIL);
                                }
                                while Instant::now() < target {
                                    std::hint::spin_loop();
                                }
                            }
                        }
                        if let Err(err) = target.session.send_datagram(pkt) {
                            res = Err(err);
                            break;
                        }
                    }
                    res
                };
                match send_res {
                    Ok(()) => {
                        let now_sent = Instant::now();
                        let send_us = now_sent.duration_since(send_start).as_micros() as u64;
                        if let Some(prev) = prev_send_instant {
                            let ifi_us = now_sent.duration_since(prev).as_micros() as u64;
                            stats_ifi_max_us = stats_ifi_max_us.max(ifi_us);
                        }
                        prev_send_instant = Some(now_sent);
                        stats_frames += 1;
                        stats_bytes += au.len() as u64;
                        stats_total_us += loop_start.elapsed().as_micros() as u64;
                        stats_capture_us += capture_us;
                        stats_capture_max_us = stats_capture_max_us.max(capture_us);
                        stats_encode_us += encode_us;
                        stats_encode_max_us = stats_encode_max_us.max(encode_us);
                        stats_send_us += send_us;
                        stats_datagrams += dgram_count;
                        if is_idr {
                            stats_keyframes += 1;
                        }
                        let win_elapsed = stats_window_start.elapsed();
                        if win_elapsed >= Duration::from_secs(1) && stats_frames > 0 {
                            let secs = win_elapsed.as_secs_f64();
                            let fps = ((stats_frames as f64 / secs).round() as u32).max(1);
                            let avg_frame_ms =
                                ((stats_total_us / stats_frames as u64) / 1000) as u32;
                            let frame_size_bytes = (stats_bytes / stats_frames as u64) as u32;
                            display.update_metrics(
                                peer,
                                Some(anchor_core::CaptureMetrics {
                                    fps,
                                    avg_frame_ms,
                                    frame_size_bytes,
                                }),
                            );
                            if crate::metrics::enabled() {
                                let cur_quic = target.session.quic_stats();
                                let bitrate_kbps =
                                    ((stats_bytes as f64 * 8.0) / (secs * 1000.0)).round() as u64;
                                crate::metrics::emit(serde_json::json!({
                                    "t": "stream",
                                    "w": enc_dims.0,
                                    "h": enc_dims.1,
                                    "fps": fps,
                                    "bitrate_kbps": bitrate_kbps,
                                    "capture_mode": if cpu_fallback { "cpu" } else { "dmabuf" },
                                    "capture_avg_us": stats_capture_us / stats_frames as u64,
                                    "capture_max_us": stats_capture_max_us,
                                    "capture_errs": stats_capture_errs,
                                    "encode_avg_us": stats_encode_us / stats_frames as u64,
                                    "encode_max_us": stats_encode_max_us,
                                    "keyframes": stats_keyframes,
                                    "avg_au_bytes": frame_size_bytes,
                                    "send_avg_us": stats_send_us / stats_frames as u64,
                                    "send_drops": stats_send_drops,
                                    "ifi_max_us": stats_ifi_max_us,
                                    "datagrams": stats_datagrams,
                                    "quic_rtt_ms": (cur_quic.rtt_us as f64 / 1000.0 * 10.0).round() / 10.0,
                                    "quic_cwnd_kb": cur_quic.cwnd_bytes / 1024,
                                    "quic_lost_pkts": cur_quic.lost_packets.saturating_sub(prev_quic.lost_packets),
                                    "quic_sent_pkts": cur_quic.sent_packets.saturating_sub(prev_quic.sent_packets),
                                    "quic_congestion": cur_quic.congestion_events.saturating_sub(prev_quic.congestion_events),
                                }));
                                prev_quic = cur_quic;
                            }
                            stats_window_start = Instant::now();
                            stats_frames = 0;
                            stats_bytes = 0;
                            stats_total_us = 0;
                            stats_capture_us = 0;
                            stats_capture_max_us = 0;
                            stats_capture_errs = 0;
                            stats_encode_us = 0;
                            stats_encode_max_us = 0;
                            stats_send_us = 0;
                            stats_send_drops = 0;
                            stats_keyframes = 0;
                            stats_datagrams = 0;
                            stats_ifi_max_us = 0;
                        }
                    }
                    Err(anchor_sdk::DatagramSendError::ConnectionClosed) => break,
                    Err(_) => {
                        // Transient send-buffer backpressure: drop this AU and
                        // schedule an immediate IDR so the receiver recovers cleanly.
                        stats_send_drops += 1;
                        force_idr = true;
                    }
                }
            }
        }

        // `backend.capture_frame` already blocks on Wayland compositor vsync
        // (~16.6ms on 60Hz virtual outputs). Adding a second `thread::sleep`
        // after a vsync-blocked capture causes phase drift and periodic 33ms
        // double-frame judder. Only pace when capture returned immediately
        // (e.g. >60Hz physical outputs).
        // At 30 fps or less, skip refreshes but wake before the next one due.
        let next_capture = if capture_us < 2_000 {
            frame_interval
        } else if target_fps <= 30 {
            frame_interval - Duration::from_millis(8)
        } else {
            Duration::ZERO
        };
        thread::sleep(next_capture.saturating_sub(loop_start.elapsed()));
    }

    display.update_metrics(peer, None);
    backend.shutdown();
    system.push_log(format!("stopped streaming {}", target_out.name));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_use_the_chosen_rate_control() {
        for rate_control in ["VBR", "CBR"] {
            let user = DesktopSettings {
                rate_control: rate_control.into(),
                ..Default::default()
            };
            assert_eq!(encoding_settings(&user).rate_control, rate_control);
        }
    }

    #[test]
    fn devices_can_ask_for_a_quality_within_limits() {
        let user = DesktopSettings {
            encode_fps: 90,
            encode_bitrate_mbps: 25,
            ..Default::default()
        };
        let rates = |fps, bitrate_kbps| stream_rates(&user, StreamQuality { fps, bitrate_kbps });
        assert_eq!(rates(0, 0), (90, 25_000_000));
        assert_eq!(rates(30, 4_000), (30, 4_000_000));
        assert_eq!(rates(1, 1), (15, 2_000_000));
        assert_eq!(rates(u32::MAX, u32::MAX), (120, 60_000_000));
    }
}
