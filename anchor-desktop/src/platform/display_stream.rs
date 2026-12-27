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

use anchor_core::{AnchorCore, CapabilityStatus, DisplayStreamEvent};
use anchor_sdk::{
    PeerId,
    video_frame::{self, FLAG_CODEC_CONFIG, FLAG_KEYFRAME, FRAME_KIND_SCREEN},
};
use tokio::runtime::Handle as TokioHandle;

use crate::{
    anchorwayland::{
        capture_backend::CaptureBackend,
        vaapi_encoder::{VaapiDeviceCtx, VaapiEncoder},
    },
    platform::capabilities::CaptureFactory,
};

enum StreamCtrl {
    Stop,
    ForceIdr,
}

/// Detect whether an Annex-B H.264 access unit contains an IDR slice (NAL type 5)
/// or SPS/PPS (NAL types 7/8).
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

/// Spawn the display stream worker listening solely to `DisplayHandle::subscribe_stream_events()`.
pub fn spawn(core: AnchorCore, rt: TokioHandle, capture_factory: Option<CaptureFactory>) {
    crate::anchorapp::settings::init_settings();
    let rt_inner = rt.clone();
    rt.spawn(async move {
        let mut events = core.display.subscribe_stream_events();
        let mut workers: HashMap<PeerId, mpsc::Sender<StreamCtrl>> = HashMap::new();

        while let Ok(ev) = events.recv().await {
            match ev {
                DisplayStreamEvent::Start {
                    peer,
                    stream_id,
                    output_name,
                    session,
                    cap_session_id,
                    flow_id,
                } => {
                    if let Some(prev) = workers.remove(&peer) {
                        let _ = prev.send(StreamCtrl::Stop);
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
                        core.display
                            .report_stream_failed(peer, stream_id, output_name, reason);
                        continue;
                    };
                    let (ctrl_tx, ctrl_rx) = mpsc::channel();
                    workers.insert(peer, ctrl_tx);

                    let system = core.system.clone();
                    let display = core.display.clone();
                    let rt_clone = rt_inner.clone();
                    thread::Builder::new()
                        .name(format!("anchor-stream-{output_name}"))
                        .spawn(move || {
                            run_capture_and_stream(
                                peer,
                                stream_id,
                                display,
                                system,
                                rt_clone,
                                session,
                                cap_session_id,
                                flow_id,
                                output_name,
                                factory,
                                ctrl_rx,
                            );
                        })
                        .ok();
                }
                DisplayStreamEvent::ForceKeyframe { peer } => {
                    if let Some(ctrl) = workers.get(&peer) {
                        let _ = ctrl.send(StreamCtrl::ForceIdr);
                    }
                }
                DisplayStreamEvent::Stop { peer } => {
                    if let Some(ctrl) = workers.remove(&peer) {
                        let _ = ctrl.send(StreamCtrl::Stop);
                    }
                }
            }
        }
    });
}

/// Frame number to start a stream at. A phone keeps one flow across streams and
/// drops frames numbered below the last it showed, so restarting at zero leaves
/// it blank until the new stream outlasts the old one. Milliseconds since the
/// first stream always run ahead of the frame count (at most 120 per second).
fn first_sequence() -> u64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// The output being captured is gone. Offer the ones still visible, except for
/// portal streams: those end when the user stops sharing, so do not move on.
fn report_missing_output(
    display: &anchor_core::DisplayHandle,
    peer: PeerId,
    stream_id: u64,
    output_name: String,
    reason: String,
    visible: &[crate::anchorwayland::capture_backend::OutputInfo],
) {
    let is_portal = |n: &str| n.starts_with("PORTAL-") || n.starts_with("VIRTUAL-");
    if is_portal(&output_name) || visible.iter().any(|o| is_portal(&o.name)) {
        display.report_stream_failed(peer, stream_id, output_name, reason);
        return;
    }
    let remaining = visible.iter().map(|o| o.name.clone()).collect();
    display.report_output_vanished(peer, stream_id, output_name, reason, remaining);
}

#[allow(clippy::too_many_arguments)]
fn run_capture_and_stream(
    peer: PeerId,
    stream_id: u64,
    display: anchor_core::DisplayHandle,
    system: anchor_core::SystemHandle,
    rt: TokioHandle,
    session: anchor_sdk::Session,
    cap_session_id: u64,
    flow_id: u64,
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
        display.report_stream_failed(peer, stream_id, output_name, err);
        return;
    }

    // Resolve target output by exact name, with bounded refresh retries for
    // newly-created virtual outputs whose wl_output global arrives slightly after IPC.
    let mut outputs = backend.get_outputs();
    let mut resolved = outputs.iter().position(|o| o.name == output_name);
    if resolved.is_none() {
        for _ in 0..5 {
            thread::sleep(Duration::from_millis(30));
            backend.refresh_outputs();
            outputs = backend.get_outputs();
            resolved = outputs.iter().position(|o| o.name == output_name);
            if resolved.is_some() {
                break;
            }
        }
    }
    // Single-stream initial XDG Portal grant: before the first portal prompt,
    // DisplayHandle may hold a wl_output name (e.g. DP-1) while the portal
    // grants a single `PORTAL-<node_id>` / `VIRTUAL-<node_id>` stream.
    if resolved.is_none()
        && outputs.len() == 1
        && (outputs[0].name.starts_with("PORTAL-") || outputs[0].name.starts_with("VIRTUAL-"))
        && !output_name.starts_with("PORTAL-")
        && !output_name.starts_with("VIRTUAL-")
    {
        resolved = Some(0);
    }

    let Some(mut out_idx) = resolved else {
        let reason = if outputs.is_empty() {
            "no capture outputs available".to_string()
        } else {
            format!("requested output '{output_name}' not found")
        };
        system.push_log(format!("screen capture: {reason}"));
        report_missing_output(&display, peer, stream_id, output_name, reason, &outputs);
        backend.shutdown();
        return;
    };
    let target_out = outputs[out_idx].clone();

    system.push_log(format!(
        "streaming {} ({}x{}) over QUIC datagrams (flow={flow_id})",
        target_out.name, target_out.width, target_out.height
    ));

    // `DisplayHandle` is the single source of truth for ScreenStatus updates.
    let _ = rt;

    let vaapi_ctx = VaapiDeviceCtx::try_new("auto");
    let mut encoder: Option<VaapiEncoder> = None;
    let mut enc_dims = (0u32, 0u32);
    let mut cpu_fallback = false;
    let mut seq = first_sequence();
    let started = Instant::now();
    let sys_settings = system.state().settings;
    let target_fps = sys_settings.encode_fps.clamp(15, 120);
    let target_bitrate = (sys_settings.encode_bitrate_mbps.clamp(2, 60) as usize) * 1_000_000;
    let frame_interval = Duration::from_micros(1_000_000 / target_fps as u64);
    let max_pacing_spread = if sys_settings.batch_display_datagrams {
        Duration::ZERO
    } else {
        Duration::from_millis(8).min(frame_interval / 2)
    };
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
    let mut prev_quic = session.quic_stats();
    let mut consecutive_capture_errs = 0u32;

    while running {
        while let Ok(msg) = ctrl_rx.try_recv() {
            match msg {
                StreamCtrl::Stop => running = false,
                StreamCtrl::ForceIdr => force_idr = true,
            }
        }
        if !running {
            break;
        }
        let loop_start = Instant::now();
        let frame = match backend.capture_frame(out_idx) {
            Ok(f) => {
                consecutive_capture_errs = 0;
                f
            }
            Err(err) => {
                stats_capture_errs += 1;
                consecutive_capture_errs += 1;
                system.push_log(format!("screencopy error on {}: {err}", target_out.name));
                backend.refresh_outputs();
                let refreshed = backend.get_outputs();
                if let Some(new_idx) = refreshed.iter().position(|o| o.name == target_out.name) {
                    out_idx = new_idx;
                } else {
                    let reason = format!("output '{}' vanished: {err}", target_out.name);
                    system.push_log(format!("screen capture stopped: {reason}"));
                    report_missing_output(
                        &display,
                        peer,
                        stream_id,
                        target_out.name.clone(),
                        reason,
                        &refreshed,
                    );
                    break;
                }
                if consecutive_capture_errs >= 10 {
                    let reason = format!(
                        "capture failed {} consecutive times on '{}': {err}",
                        consecutive_capture_errs, target_out.name
                    );
                    system.push_log(format!("screen capture stopped: {reason}"));
                    display.report_stream_failed(
                        peer,
                        stream_id,
                        target_out.name.clone(),
                        reason,
                    );
                    break;
                }
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        let capture_us = loop_start.elapsed().as_micros() as u64;

        let fourcc = frame.format.to_drm_fourcc();
        if encoder.is_none() || enc_dims != (frame.width, frame.height) {
            match VaapiEncoder::new(
                vaapi_ctx.as_ref(),
                frame.width,
                frame.height,
                target_bitrate,
                target_fps,
                fourcc,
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
            seq = seq.wrapping_add(1);
            let flags = h264_au_flags(&au);
            let is_idr = (flags & video_frame::FLAG_KEYFRAME) != 0;
            let pts_us = started.elapsed().as_micros() as u64;
            let send_start = Instant::now();
            if let Ok(datagrams) = video_frame::fragment_frame_with_parity(
                FRAME_KIND_SCREEN,
                flags,
                cap_session_id,
                flow_id,
                seq,
                pts_us,
                1,
                &au,
            ) {
                let dgram_count = datagrams.len() as u64;
                let spread = pacing_spread_for_datagrams(datagrams.len(), max_pacing_spread);
                let send_res = if spread.is_zero() {
                    session.send_datagrams(&datagrams)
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
                        if let Err(err) = session.send_datagram(pkt) {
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
                            display.update_metrics_for_stream(
                                peer,
                                stream_id,
                                Some(anchor_core::CaptureMetrics {
                                    fps,
                                    avg_frame_ms,
                                    frame_size_bytes,
                                }),
                            );
                            if crate::metrics::enabled() {
                                let cur_quic = session.quic_stats();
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
        if capture_us < 2_000 {
            let elapsed = loop_start.elapsed();
            if elapsed < frame_interval {
                thread::sleep(frame_interval - elapsed);
            }
        }
    }

    display.update_metrics_for_stream(peer, stream_id, None);
    backend.shutdown();
    system.push_log(format!("stopped streaming {}", target_out.name));
}
