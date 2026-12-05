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

use anchor_core::{AnchorCore, DisplayStreamEvent};
use anchor_sdk::{
    PeerId,
    video_frame::{self, FLAG_CODEC_CONFIG, FLAG_KEYFRAME, FRAME_KIND_SCREEN},
};
use tokio::runtime::Handle as TokioHandle;

use crate::anchorwayland::{
    capture_backend::CaptureBackend,
    screencopy::WaylandScreencopyBackend,
    vaapi_encoder::{VaapiDeviceCtx, VaapiEncoder},
};

enum StreamCtrl {
    Stop,
    ForceIdr,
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

/// Spawn the display stream worker listening solely to `DisplayHandle::subscribe_stream_events()`.
pub fn spawn(core: AnchorCore, rt: TokioHandle) {
    crate::anchorapp::settings::init_settings();
    let rt_inner = rt.clone();
    rt.spawn(async move {
        let mut events = core.display.subscribe_stream_events();
        let mut workers: HashMap<PeerId, mpsc::Sender<StreamCtrl>> = HashMap::new();

        while let Ok(ev) = events.recv().await {
            match ev {
                DisplayStreamEvent::Start {
                    peer,
                    output_name,
                    session,
                    cap_session_id,
                    flow_id,
                } => {
                    if let Some(prev) = workers.remove(&peer) {
                        let _ = prev.send(StreamCtrl::Stop);
                    }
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
                                display,
                                system,
                                rt_clone,
                                session,
                                cap_session_id,
                                flow_id,
                                output_name,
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

#[allow(clippy::too_many_arguments)]
fn run_capture_and_stream(
    peer: PeerId,
    display: anchor_core::DisplayHandle,
    system: anchor_core::SystemHandle,
    rt: TokioHandle,
    session: anchor_sdk::Session,
    cap_session_id: u64,
    flow_id: u64,
    output_name: String,
    ctrl_rx: mpsc::Receiver<StreamCtrl>,
) {
    let mut backend = WaylandScreencopyBackend::new();
    if let Err(err) = backend.init() {
        system.push_log(format!("screen capture init failed: {err}"));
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
        "streaming {} ({}x{}) over QUIC datagrams (flow={flow_id})",
        target_out.name, target_out.width, target_out.height
    ));

    // `DisplayHandle` is the single source of truth for ScreenStatus updates.
    let _ = rt;

    let vaapi_ctx = VaapiDeviceCtx::try_new("auto");
    let mut encoder: Option<VaapiEncoder> = None;
    let mut enc_dims = (0u32, 0u32);
    let mut cpu_fallback = false;
    let mut seq = 0u64;
    let started = Instant::now();
    let frame_interval = Duration::from_micros(16_666);
    let mut force_idr = true;
    let mut running = true;
    let mut stats_window_start = Instant::now();
    let mut stats_frames = 0u32;
    let mut stats_bytes = 0u64;
    let mut stats_encode_us = 0u64;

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
            Ok(f) => f,
            Err(err) => {
                system.push_log(format!("screencopy error: {err}"));
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        };

        let fourcc = frame.format.to_drm_fourcc();
        if encoder.is_none() || enc_dims != (frame.width, frame.height) {
            match VaapiEncoder::new(
                vaapi_ctx.as_ref(),
                frame.width,
                frame.height,
                15_000_000,
                60,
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

        if let Some(au) = encoded_au
            && !au.is_empty()
        {
            seq = seq.wrapping_add(1);
            let flags = h264_au_flags(&au);
            let pts_us = started.elapsed().as_micros() as u64;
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
                match session.send_datagrams(&datagrams) {
                    Ok(()) => {
                        stats_frames += 1;
                        stats_bytes += au.len() as u64;
                        stats_encode_us += loop_start.elapsed().as_micros() as u64;
                        let win_elapsed = stats_window_start.elapsed();
                        if win_elapsed >= Duration::from_secs(1) && stats_frames > 0 {
                            let fps = ((stats_frames as f64 / win_elapsed.as_secs_f64()).round()
                                as u32)
                                .max(1);
                            let avg_frame_ms =
                                ((stats_encode_us / stats_frames as u64) / 1000) as u32;
                            let frame_size_bytes = (stats_bytes / stats_frames as u64) as u32;
                            display.update_metrics(
                                peer,
                                Some(anchor_core::CaptureMetrics {
                                    fps,
                                    avg_frame_ms,
                                    frame_size_bytes,
                                }),
                            );
                            stats_window_start = Instant::now();
                            stats_frames = 0;
                            stats_bytes = 0;
                            stats_encode_us = 0;
                        }
                    }
                    Err(anchor_sdk::DatagramSendError::ConnectionClosed) => break,
                    Err(_) => {
                        // Transient send-buffer backpressure: drop this AU and
                        // schedule an immediate IDR so the receiver recovers cleanly.
                        force_idr = true;
                    }
                }
            }
        }

        let elapsed = loop_start.elapsed();
        if elapsed < frame_interval {
            thread::sleep(frame_interval - elapsed);
        }
    }

    display.update_metrics(peer, None);
    backend.shutdown();
    system.push_log(format!("stopped streaming {}", target_out.name));
}
