//! Phone camera H.264 receiver and Linux `v4l2loopback` virtual webcam bridge.
//!
//! Pipeline:
//!   `PeersHandle` (`org.anchor.camera@1` datagram flow, `ANFR` `FRAME_KIND_CAMERA`)
//!       -> `anchor_sdk::video_frame::Reassembler`
//!       -> bounded `std::sync::mpsc::SyncSender<Vec<u8>>`
//!       -> dedicated H.264 software decoder thread (`ffmpeg-next`)
//!       -> fixed 1280x720 YUV420P (`YU12`) letterboxed + mirrored canvas
//!       -> `/dev/video*` (`v4l2loopback`)
//!
//! Also watches `core.camera.watch()` for `CameraState` changes (fps, bitrate,
//! torch, zoom, exposure) and sends `CameraControl` records to the active phone
//! over `LinkPreference::QuicOnly`.
//!
//! Zero `Arc<Mutex<_>>`: all coordination uses Tokio tasks, channels, and watch streams.

use std::{
    collections::HashMap,
    ffi::CString,
    fs,
    os::{
        fd::{AsRawFd, OwnedFd, RawFd},
        unix::fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Once,
        atomic::{AtomicU32, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use anchor_core::{AnchorCore, CameraHandle, CameraState};
use anchor_sdk::{
    LinkPreference, PeerEvent, PeerId, PeersHandle, Session, SessionEvent, SessionGen, camera,
    v2::capabilities::camera::{
        CameraState as V2CameraState, CameraStatus, camera_control::Kind as CameraControlKind,
    },
    video_frame::{self, FRAME_KIND_CAMERA},
};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::ffi;
use tokio::{runtime::Handle as TokioHandle, sync::broadcast, task::JoinHandle};

/// Default pinned device number for Anchor's virtual camera (`/dev/video42`).
pub const DEFAULT_VIDEO_NR: u32 = 42;
/// Default `v4l2loopback` card label created by Anchor.
pub const ANCHOR_CARD_LABEL: &str = "Anchor Camera";

/// Load the `v4l2loopback` kernel module via `pkexec modprobe` (native Polkit prompt)
/// and return the created `/dev/video*` path.
pub fn load_v4l2loopback() -> Result<PathBuf, String> {
    if let Some(existing) = detect_loopback_device() {
        return Ok(existing);
    }
    let out = std::process::Command::new("pkexec")
        .args([
            "modprobe",
            "v4l2loopback",
            "devices=1",
            &format!("video_nr={DEFAULT_VIDEO_NR}"),
            &format!("card_label={ANCHOR_CARD_LABEL}"),
            "exclusive_caps=1",
        ])
        .output()
        .map_err(|e| format!("failed to launch pkexec: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "cancelled or modprobe failed".into()
        } else {
            stderr
        });
    }
    for _ in 0..10 {
        if let Some(dev) = detect_loopback_device() {
            return Ok(dev);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("v4l2loopback loaded, but /dev/video42 was not detected".into())
}

/// Fixed output geometry for the V4L2 loopback device so readers (OBS, Chrome,
/// Zoom, ffplay) never see mid-stream format changes on phone rotation.
pub(crate) const OUTPUT_WIDTH: i32 = 1280;
pub(crate) const OUTPUT_HEIGHT: i32 = 720;

// ── V4L2 ioctl structs & constants ──────────────────────────────────────────

const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

const fn ior(type_char: u8, nr: u8, size: usize) -> u64 {
    (2u64 << 30) | ((size as u64) << 16) | ((type_char as u64) << 8) | (nr as u64)
}

const fn iowr(type_char: u8, nr: u8, size: usize) -> u64 {
    (3u64 << 30) | ((size as u64) << 16) | ((type_char as u64) << 8) | (nr as u64)
}

/// Planar YUV 4:2:0 (`YU12` / `V4L2_PIX_FMT_YUV420`).
const V4L2_PIX_FMT_YUV420: u32 = fourcc(b'Y', b'U', b'1', b'2');
const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32, // V4L2_FIELD_NONE = 1
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32, // V4L2_COLORSPACE_JPEG = 8
    priv_: u32,
    flags: u32,
    enc_fmt: u32,
    quantization: u32,
    xfer_func: u32,
}

#[repr(C)]
struct V4l2Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
struct V4l2Format {
    type_: u32,
    _pad: [u8; 4],
    pix: V4l2PixFormat,
    _rest: [u8; 200 - std::mem::size_of::<V4l2PixFormat>()],
}

const VIDIOC_QUERYCAP: u64 = ior(b'V', 0, std::mem::size_of::<V4l2Capability>());
const VIDIOC_S_FMT: u64 = iowr(b'V', 5, std::mem::size_of::<V4l2Format>());

// ── Public API ──────────────────────────────────────────────────────────────

/// Detect an existing Linux `v4l2loopback` device suitable for Anchor Camera.
///
/// Search order:
/// 1. Pinned `/dev/video42` if present and backed by a `loopback` V4L2 driver.
/// 2. `/sys/devices/virtual/video4linux/video*` entries matching `"Anchor Camera"`
///    (case-insensitive). Never route phone video into another app's loopback.
pub fn detect_loopback_device() -> Option<PathBuf> {
    let pinned = PathBuf::from(format!("/dev/video{DEFAULT_VIDEO_NR}"));
    if is_loopback_device(&pinned) {
        return Some(pinned);
    }

    let sysfs_root = Path::new("/sys/devices/virtual/video4linux");
    if let Ok(entries) = fs::read_dir(sysfs_root) {
        let mut candidates: Vec<(u32, String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            let Some(nr) = parse_video_device_number(name_str) else {
                continue;
            };
            let dev_path = PathBuf::from(format!("/dev/{name_str}"));
            if !is_loopback_device(&dev_path) {
                continue;
            }
            let card_label = fs::read_to_string(entry.path().join("name"))
                .unwrap_or_default()
                .trim()
                .to_string();
            candidates.push((nr, card_label, dev_path));
        }

        candidates.sort_by_key(|(nr, _, _)| *nr);
        if let Some((_, _, path)) = candidates
            .iter()
            .find(|(_, label, _)| label.eq_ignore_ascii_case(ANCHOR_CARD_LABEL))
        {
            return Some(path.clone());
        }
    }

    None
}

fn auto_create_enabled(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|v| v.trim() == "true")
}

fn save_auto_create(path: &Path, enabled: bool) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    use std::io::Write;
    writeln!(file, "{enabled}")?;
    file.persist(path)?;
    Ok(())
}

/// Spawn the phone-camera V4L2 loopback bridge and camera control dispatcher.
///
/// - Probes for an existing `v4l2loopback` device on startup and logs status via
///   `core.system.push_log(...)`.
/// - Subscribes to `core.peers.subscribe()` for `org.anchor.camera@1` datagram
///   flows (`FRAME_TYPE_URL` / `FRAME_KIND_CAMERA`), reassembles `ANFR` frames,
///   decodes H.264 to YUV420P, and writes them to the loopback device when present.
/// - Watches `core.camera.watch()` and sends `CameraControl` records when fps,
///   bitrate, torch, zoom, or exposure change.
pub fn spawn(core: AnchorCore, rt: TokioHandle, config_dir: &Path) {
    let pref = config_dir.join("camera_auto_load");
    let enabled = auto_create_enabled(&pref);
    core.system.update_settings(|s| s.camera_auto_load = enabled);
    let mut settings = core.system.watch();
    let camera = core.camera.clone();
    let system = core.system.clone();
    rt.spawn(async move {
        let mut previous = enabled;
        while settings.changed().await.is_ok() {
            let next = settings.borrow_and_update().settings.camera_auto_load;
            if next == previous {
                continue;
            }
            previous = next;
            if let Err(err) = save_auto_create(&pref, next) {
                system.push_log(format!("camera: cannot save auto-create: {err}"));
            }
            if next {
                camera.request_loopback();
            }
        }
    });

    // Keep the decoder and datagram receivers alive across output changes.
    let output = Arc::new(CameraOutput::default());
    let (tx, rx) = mpsc::sync_channel(4);
    let decoder = output.clone();
    let camera = core.camera.clone();
    if let Err(err) = thread::Builder::new().name("anchor-camera".into()).spawn(move || {
        if let Err(err) = decoder_loop(decoder, rx) {
            camera.finish_loopback(Err(format!("Decoder failed: {err}")));
        }
    }) {
        core.camera.finish_loopback(Err(err.to_string()));
        return;
    }
    let existing = detect_loopback_device();
    if enabled || existing.is_some() {
        core.camera.request_loopback();
    }
    rt.spawn(manage_output(core.clone(), output.clone(), existing));
    let camera = core.camera.clone();
    rt.spawn(async move {
        let mut start = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let count = output.decoded.swap(0, Ordering::Relaxed);
            camera.set_decoded_fps((count as f64 / start.elapsed().as_secs_f64()).round() as u32);
            start = Instant::now();
        }
    });
    rt.spawn(run_camera_actor(core, tx));
}

async fn manage_output(core: AnchorCore, output: Arc<CameraOutput>, mut existing: Option<PathBuf>) {
    let mut watch = core.camera.watch();
    loop {
        let create = watch.borrow_and_update().creating_loopback;
        if create {
            let detected = existing.take();
            let result = tokio::task::spawn_blocking(move || {
                let path = match detected {
                    Some(path) => path,
                    None => load_v4l2loopback()?,
                };
                open_output(&path).map(|sink| (path, sink))
            })
            .await
            .unwrap_or_else(|err| Err(err.to_string()));
            match result {
                Ok((path, sink)) => {
                    output.replace(sink);
                    core.system.push_log(format!("camera: V4L2 ready at {}", path.display()));
                    core.camera.finish_loopback(Ok(path));
                }
                Err(err) => {
                    core.system.push_log(format!("camera: {err}"));
                    core.camera.finish_loopback(Err(err));
                }
            }
        }
        if core.camera.state().loopback_device.is_none() {
            match anchor_pipewire::PipeWireCameraSink::new(OUTPUT_WIDTH as u32, OUTPUT_HEIGHT as u32)
            {
                Ok(pw) => {
                    output.replace(CameraFrameSink::PipeWire(pw));
                    core.camera.set_pipewire_ready();
                    core.system.push_log("camera: PipeWire ready");
                }
                Err(err) => core.system.push_log(format!("camera: PipeWire unavailable: {err}")),
            }
        }
        if watch.changed().await.is_err() {
            break;
        }
    }
}

// ── Camera Actor Task ───────────────────────────────────────────────────────

struct ActiveFlow {
    flow_id: u64,
    task: JoinHandle<()>,
}

async fn run_camera_actor(core: AnchorCore, frame_tx: SyncSender<Vec<u8>>) {
    let mut peer_events = core.peers.subscribe();
    let mut cam_watch = core.camera.watch();
    let mut last_cam_state = cam_watch.borrow().clone();

    let mut open_caps: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
    let mut active_flows: HashMap<PeerId, ActiveFlow> = HashMap::new();
    let mut active_streaming_peer: Option<PeerId> = None;

    loop {
        tokio::select! {
            ev = peer_events.recv() => {
                match ev {
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        open_caps.remove(&(peer, generation));
                        if let Some(flow) = active_flows.remove(&peer) {
                            flow.task.abort();
                        }
                        if active_streaming_peer == Some(peer) {
                            active_streaming_peer = active_flows.keys().next().copied();
                        }
                    }
                    Ok(PeerEvent::SessionEvent { peer, generation, event }) => {
                        match event {
                            SessionEvent::CapabilityOpenRequested {
                                capability_session_id,
                                capability_name,
                                capability_major,
                                ..
                            } if capability_name == camera::CAPABILITY_NAME
                                && capability_major == camera::CAPABILITY_MAJOR =>
                            {
                                open_caps.insert((peer, generation), capability_session_id);
                            }
                            SessionEvent::CapabilityClosed {
                                capability_session_id,
                                ..
                            } => {
                                open_caps.retain(|(p, _), cid| {
                                    !(*p == peer && *cid == capability_session_id)
                                });
                            }
                            SessionEvent::DatagramFlowOpenRequested {
                                capability_session_id,
                                flow_id,
                                payload_type_url,
                                ..
                            } if payload_type_url == camera::FRAME_TYPE_URL => {
                                open_caps.insert((peer, generation), capability_session_id);
                                if let Some(prev) = active_flows.remove(&peer) {
                                    prev.task.abort();
                                }

                                let Ok(Some((cur_gen, session))) = core
                                    .peers
                                    .session_for(peer, LinkPreference::QuicOnly)
                                    .await
                                else {
                                    continue;
                                };
                                if cur_gen != generation {
                                    continue;
                                }

                                active_streaming_peer = Some(peer);
                                core.system.push_log(format!(
                                    "camera: receiving H.264 flow={flow_id} from peer {:02x}{:02x}…",
                                    peer.0[0], peer.0[1]
                                ));

                                let task = tokio::spawn(run_datagram_receiver(
                                    peer,
                                    session,
                                    capability_session_id,
                                    flow_id,
                                    core.camera.watch(),
                                    frame_tx.clone(),
                                ));
                                active_flows.insert(
                                    peer,
                                    ActiveFlow {
                                        flow_id,
                                        task,
                                    },
                                );
                            }
                            SessionEvent::DatagramFlowClosed { flow_id } => {
                                if let Some(existing) = active_flows.get(&peer)
                                    && existing.flow_id == flow_id
                                    && let Some(flow) = active_flows.remove(&peer)
                                {
                                    flow.task.abort();
                                    if active_streaming_peer == Some(peer) {
                                        active_streaming_peer = active_flows.keys().next().copied();
                                    }
                                    core.system.push_log(format!(
                                        "camera: flow={flow_id} closed by peer {:02x}{:02x}…",
                                        peer.0[0], peer.0[1]
                                    ));
                                }
                            }
                            SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            } if type_url == camera::STATUS_TYPE_URL => {
                                if let Ok(status) = camera::decode_status(&payload) {
                                    core.system.push_log(format!(
                                        "camera: peer {:02x}{:02x}… status state={} {}x{} @{}fps {}kbps",
                                        peer.0[0],
                                        peer.0[1],
                                        status.state,
                                        status.width,
                                        status.height,
                                        status.fps,
                                        status.bitrate_kbps
                                    ));
                                    apply_phone_status(&core.camera, peer, status);
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        log::debug!("[camera] peer event bus lagged by {skipped} events");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
            changed = cam_watch.changed() => {
                if changed.is_err() {
                    break;
                }
                let next_state = cam_watch.borrow().clone();

                // Send Start / Stop to remote phone when `source_peer` toggles.
                if last_cam_state.source_peer != next_state.source_peer {
                    if let Some(old_peer) = last_cam_state.source_peer {
                        let stop = camera::CameraControl {
                            kind: CameraControlKind::Stop as i32,
                            ..Default::default()
                        };
                        let _ = send_camera_control(&core.peers, old_peer, stop, &mut open_caps).await;
                    }
                    if let Some(new_peer) = next_state.source_peer {
                        let start = camera::CameraControl {
                            kind: CameraControlKind::Start as i32,
                            ..Default::default()
                        };
                        let _ = send_camera_control(&core.peers, new_peer, start, &mut open_caps).await;
                    }
                }

                let controls = diff_camera_controls(&last_cam_state, &next_state);
                last_cam_state = next_state.clone();

                let target_peer = next_state.source_peer.or(active_streaming_peer);
                if controls.is_empty() {
                    continue;
                }
                let Some(peer) = target_peer else {
                    continue;
                };

                for control in controls {
                    let kind = control.kind;
                    match send_camera_control(&core.peers, peer, control, &mut open_caps).await {
                        Ok(()) => {
                            core.system.push_log(format!(
                                "camera: sent control kind={kind} to peer {:02x}{:02x}…",
                                peer.0[0], peer.0[1]
                            ));
                        }
                        Err(err) => {
                            log::warn!("[camera] failed to send control kind={kind}: {err}");
                        }
                    }
                }
            }
        }
    }

    for (_, flow) in active_flows {
        flow.task.abort();
    }
}

async fn run_datagram_receiver(
    peer: PeerId,
    session: Session,
    capability_session_id: u64,
    flow_id: u64,
    cam_watch: tokio::sync::watch::Receiver<CameraState>,
    frame_tx: SyncSender<Vec<u8>>,
) {
    let mut reassembler = video_frame::Reassembler::default();
    let mut frames_received: u64 = 0;
    let mut last_delivered_seq: Option<u64> = None;
    let mut awaiting_keyframe = false;

    loop {
        let datagram = match session.recv_datagram_for_flow(flow_id).await {
            Ok(d) => d,
            Err(err) => {
                log::info!(
                    "[camera] datagram receiver ended for peer {:02x}{:02x}…: {err}",
                    peer.0[0],
                    peer.0[1]
                );
                break;
            }
        };

        let header = video_frame::FrameHeader::decode(&datagram).ok().map(|(h, _)| h);
        let Some(frame) = reassembler.add_datagram(
            &datagram,
            FRAME_KIND_CAMERA,
            capability_session_id,
            flow_id,
        ) else {
            continue;
        };

        // Respect explicit source_peer selection when set; when None, allow any
        // connected camera-streaming peer.
        let selected = cam_watch.borrow().source_peer;
        if selected.is_some() && selected != Some(peer) {
            continue;
        }

        let seq = header.map(|h| h.sequence).unwrap_or(0);
        // Detect IDR keyframe directly from the reassembled H.264 Annex-B NAL units
        // (immune to parity datagrams whose `header.flags` stores XOR payload length).
        let is_keyframe = contains_h264_idr(&frame);

        if let Some(prev) = last_delivered_seq
            && seq != prev.wrapping_add(1)
            && !is_keyframe
        {
            awaiting_keyframe = true;
        }
        if awaiting_keyframe {
            if !is_keyframe {
                continue;
            }
            awaiting_keyframe = false;
        }

        frames_received += 1;
        if frame_tx.try_send(frame).is_err() {
            awaiting_keyframe = true;
            log::debug!(
                "[camera] dropped frame #{frames_received} from {:02x}{:02x}… (decoder busy; awaiting keyframe)",
                peer.0[0],
                peer.0[1]
            );
        } else {
            last_delivered_seq = Some(seq);
        }
    }
}

/// Returns `true` if `annex_b` contains an H.264 IDR slice (NAL type 5).
fn contains_h264_idr(annex_b: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < annex_b.len() {
        let start_len = if annex_b[i] == 0 && annex_b[i + 1] == 0 && annex_b[i + 2] == 1 {
            3
        } else if i + 4 < annex_b.len()
            && annex_b[i] == 0
            && annex_b[i + 1] == 0
            && annex_b[i + 2] == 0
            && annex_b[i + 3] == 1
        {
            4
        } else {
            i += 1;
            continue;
        };
        let nal_idx = i + start_len;
        if nal_idx < annex_b.len() && (annex_b[nal_idx] & 0x1F) == 5 {
            return true;
        }
        i = nal_idx + 1;
    }
    false
}

/// Reflect what the phone says about its camera, so a refused start explains
/// itself instead of leaving the phone selected with no video.
fn apply_phone_status(camera: &CameraHandle, peer: PeerId, status: CameraStatus) {
    match V2CameraState::try_from(status.state) {
        Ok(V2CameraState::Failed) => {
            let reason = if status.failure_reason.is_empty() {
                "The phone could not start its camera.".into()
            } else {
                status.failure_reason
            };
            camera.end_stream(peer, Some(reason));
        }
        Ok(V2CameraState::Starting | V2CameraState::Streaming) => camera.clear_stream_error(peer),
        _ => {}
    }
}

async fn send_camera_control(
    peers: &PeersHandle,
    peer: PeerId,
    control: camera::CameraControl,
    open_caps: &mut HashMap<(PeerId, SessionGen), u64>,
) -> Result<(), String> {
    let Some((session_gen, session)) = peers
        .session_for(peer, LinkPreference::QuicOnly)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Err("peer not connected over QUIC".into());
    };

    let cid = ensure_camera_capability_open(peers, peer, session_gen, &session, open_caps).await?;
    let payload = camera::encode_control(control);
    if let Err(err) = session
        .send_record(cid, camera::CONTROL_TYPE_URL, payload)
        .await
    {
        open_caps.remove(&(peer, session_gen));
        return Err(err.to_string());
    }
    Ok(())
}

async fn ensure_camera_capability_open(
    peers: &PeersHandle,
    peer: PeerId,
    session_gen: SessionGen,
    session: &Session,
    cache: &mut HashMap<(PeerId, SessionGen), u64>,
) -> Result<u64, String> {
    if let Some(&cid) = cache.get(&(peer, session_gen)) {
        return Ok(cid);
    }

    let Some((ep_id, _)) =
        session
            .peer()
            .find_capability(None, camera::CAPABILITY_NAME, camera::CAPABILITY_MAJOR)
    else {
        return Err(format!(
            "peer does not advertise {}@{}",
            camera::CAPABILITY_NAME,
            camera::CAPABILITY_MAJOR
        ));
    };
    let ep_id = ep_id.to_string();
    let mut wait_rx = peers.subscribe();
    let (req_id, cid) = session
        .request_capability_open(&ep_id, camera::CAPABILITY_NAME, camera::CAPABILITY_MAJOR)
        .await
        .map_err(|e| e.to_string())?;

    let opened = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match wait_rx.recv().await {
                Ok(PeerEvent::SessionEvent {
                    peer: ev_peer,
                    generation: ev_gen,
                    event:
                        SessionEvent::CapabilityOpened {
                            response_to,
                            capability_session_id,
                        },
                }) if ev_peer == peer
                    && ev_gen == session_gen
                    && response_to == req_id
                    && capability_session_id == cid =>
                {
                    return Ok(cid);
                }
                Ok(PeerEvent::Disconnected {
                    peer: ev_peer,
                    generation: ev_gen,
                }) if ev_peer == peer && ev_gen == session_gen => {
                    return Err("peer disconnected".to_string());
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Err("event bus closed".to_string());
                }
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| "timed out waiting for camera CapabilityOpened".to_string())??;

    cache.insert((peer, session_gen), opened);
    Ok(opened)
}

/// Pure diff helper that translates `CameraState` changes into typed
/// `CameraControl` messages for the remote phone.
pub fn diff_camera_controls(prev: &CameraState, next: &CameraState) -> Vec<camera::CameraControl> {
    let mut controls = Vec::new();

    if prev.fps != next.fps || prev.bitrate_kbps != next.bitrate_kbps {
        controls.push(camera::CameraControl {
            kind: CameraControlKind::SetStreamParams as i32,
            fps: next.fps,
            bitrate_kbps: next.bitrate_kbps,
            ..Default::default()
        });
    }

    if prev.torch != next.torch {
        controls.push(camera::CameraControl {
            kind: CameraControlKind::SetTorch as i32,
            torch_enabled: next.torch,
            ..Default::default()
        });
    }

    if (prev.zoom - next.zoom).abs() > f32::EPSILON {
        controls.push(camera::CameraControl {
            kind: CameraControlKind::SetZoomRatio as i32,
            zoom_ratio: next.zoom,
            ..Default::default()
        });
    }

    if prev.exposure != next.exposure {
        controls.push(camera::CameraControl {
            kind: CameraControlKind::SetExposure as i32,
            exposure: next.exposure,
            ..Default::default()
        });
    }

    controls
}

// ── V4L2 device probing & setup ─────────────────────────────────────────────

/// Parse `"video42"` -> `Some(42)`. Rejects non-`video<digits>` names.
pub fn parse_video_device_number(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("video")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u32>().ok()
}

fn is_loopback_device(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    let Some(path_str) = path.to_str() else {
        return false;
    };
    query_v4l2_driver(path_str).is_some_and(|driver| driver.contains("loopback"))
}

fn query_v4l2_driver(path: &str) -> Option<String> {
    let c_path = CString::new(path).ok()?;
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK) };
    if fd < 0 {
        return None;
    }

    let mut cap = V4l2Capability {
        driver: [0; 16],
        card: [0; 32],
        bus_info: [0; 32],
        version: 0,
        capabilities: 0,
        device_caps: 0,
        reserved: [0; 3],
    };
    let ret = unsafe { libc::ioctl(fd, VIDIOC_QUERYCAP, std::ptr::addr_of_mut!(cap)) };
    unsafe { libc::close(fd) };

    if ret < 0 {
        return None;
    }

    let nul = cap.driver.iter().position(|&b| b == 0).unwrap_or(16);
    Some(String::from_utf8_lossy(&cap.driver[..nul]).into_owned())
}

fn set_v4l2_format(fd: RawFd, width: u32, height: u32) -> bool {
    let pix = V4l2PixFormat {
        width,
        height,
        pixelformat: V4L2_PIX_FMT_YUV420,
        field: 1,
        bytesperline: width,
        sizeimage: width * height * 3 / 2,
        colorspace: 8,
        priv_: 0,
        flags: 0,
        enc_fmt: 0,
        quantization: 0,
        xfer_func: 0,
    };

    let mut fmt = V4l2Format {
        type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
        _pad: [0u8; 4],
        pix,
        _rest: [0u8; 200 - std::mem::size_of::<V4l2PixFormat>()],
    };

    let ret = unsafe { libc::ioctl(fd, VIDIOC_S_FMT, std::ptr::addr_of_mut!(fmt)) };
    if ret < 0 {
        log::error!(
            "[camera] VIDIOC_S_FMT failed: {}",
            std::io::Error::last_os_error()
        );
        false
    } else {
        log::info!("[camera] V4L2 format set: {width}x{height} YUV420 (YU12)");
        true
    }
}

/// Write a single black YUV420P frame to prime the loopback device so video
/// readers can open it before the first phone frame arrives.
fn warmup_device(fd: RawFd, width: u32, height: u32) -> Result<(), String> {
    let w = width as usize;
    let h = height as usize;
    let y_size = w * h;
    let uv_size = w * h / 4;
    let total = y_size + 2 * uv_size;

    let mut buf = Vec::with_capacity(total);
    buf.resize(y_size, 16u8);
    buf.resize(y_size + uv_size, 128u8);
    buf.resize(total, 128u8);

    let ret = unsafe { libc::write(fd, buf.as_ptr().cast(), total) };
    if ret < 0 {
        return Err(format!(
            "[camera] warm-up write failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    if ret as usize != total {
        return Err("Incomplete webcam warm-up write".into());
    }
    Ok(())
}

// ── FFmpeg H.264 decoder + V4L2 writer thread ───────────────────────────────

enum CameraFrameSink {
    V4l2(OwnedFd),
    PipeWire(anchor_pipewire::PipeWireCameraSink),
}

impl CameraFrameSink {
    fn write_i420(&self, canvas: &[u8]) {
        match self {
            Self::V4l2(fd) => {
                let _ = unsafe { libc::write(fd.as_raw_fd(), canvas.as_ptr().cast(), canvas.len()) };
            }
            Self::PipeWire(pw) => pw.push_i420_frame(canvas),
        }
    }
}

#[derive(Default)]
struct CameraOutput {
    sink: Mutex<Option<CameraFrameSink>>,
    decoded: AtomicU32,
}

impl CameraOutput {
    fn replace(&self, sink: CameraFrameSink) {
        let old = self.sink.lock().unwrap().replace(sink);
        drop(old);
    }

    fn write_i420(&self, canvas: &[u8]) {
        self.decoded.fetch_add(1, Ordering::Relaxed);
        if let Some(sink) = self.sink.lock().unwrap().as_ref() {
            sink.write_i420(canvas);
        }
    }
}

fn open_output(path: &Path) -> Result<CameraFrameSink, String> {
    let fd: OwnedFd = fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| format!("Cannot open {}: {err}", path.display()))?
        .into();
    let raw = fd.as_raw_fd();
    if !set_v4l2_format(raw, OUTPUT_WIDTH as u32, OUTPUT_HEIGHT as u32) {
        return Err(format!("Cannot configure {} for 720p output", path.display()));
    }
    warmup_device(raw, OUTPUT_WIDTH as u32, OUTPUT_HEIGHT as u32)?;
    Ok(CameraFrameSink::V4l2(fd))
}

fn ffmpeg_packet_size(len: usize) -> Option<i32> {
    i32::try_from(len).ok()
}

fn has_valid_frame_dimensions(width: i32, height: i32) -> bool {
    width > 0 && height > 0
}

/// Compute even-aligned letterbox rect `(inner_w, inner_h, off_x, off_y)`
/// fitting `(src_w, src_h)` inside `(out_w, out_h)` while preserving aspect ratio.
pub fn compute_letterbox_rect(
    src_w: i32,
    src_h: i32,
    out_w: i32,
    out_h: i32,
) -> (i32, i32, i32, i32) {
    let in_aspect = src_w as f64 / src_h as f64;
    let out_aspect = out_w as f64 / out_h as f64;
    let (inner_w, inner_h) = if in_aspect > out_aspect {
        let h2 = (out_w as f64 / in_aspect).round() as i32;
        (out_w, (h2 & !1).max(2).min(out_h))
    } else {
        let w2 = (out_h as f64 * in_aspect).round() as i32;
        ((w2 & !1).max(2).min(out_w), out_h)
    };
    let off_x = ((out_w - inner_w) / 2) & !1;
    let off_y = ((out_h - inner_h) / 2) & !1;
    (inner_w, inner_h, off_x, off_y)
}

#[allow(clippy::too_many_arguments)]
fn fill_plane_margins(
    plane: &mut [u8],
    stride: usize,
    plane_h: usize,
    off_x: usize,
    off_y: usize,
    inner_w: usize,
    inner_h: usize,
    val: u8,
) {
    plane[..off_y * stride].fill(val);
    plane[(off_y + inner_h) * stride..plane_h * stride].fill(val);
    for row in off_y..off_y + inner_h {
        let start = row * stride;
        plane[start..start + off_x].fill(val);
        plane[start + off_x + inner_w..start + stride].fill(val);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn copy_plane_mirrored(
    canvas: &mut [u8],
    canvas_base: usize,
    canvas_stride: usize,
    dst_col: usize,
    dst_row: usize,
    src_data: *const u8,
    src_stride: i32,
    copy_w: usize,
    copy_h: usize,
) -> bool {
    let Ok(src_stride) = usize::try_from(src_stride) else {
        return false;
    };
    if src_data.is_null()
        || copy_w > src_stride
        || copy_w > canvas_stride.saturating_sub(dst_col)
    {
        return false;
    }

    if copy_h == 0 {
        return true;
    }
    let Some(last_row) = dst_row.checked_add(copy_h - 1) else {
        return false;
    };
    let Some(end_offset) = last_row
        .checked_mul(canvas_stride)
        .and_then(|offset| offset.checked_add(dst_col))
        .and_then(|offset| offset.checked_add(copy_w))
        .and_then(|offset| canvas_base.checked_add(offset))
    else {
        return false;
    };
    if end_offset > canvas.len() || copy_h.saturating_sub(1).checked_mul(src_stride).is_none() {
        return false;
    }

    for row in 0..copy_h {
        unsafe {
            let src = std::slice::from_raw_parts(src_data.add(row * src_stride), copy_w);
            let dst = std::slice::from_raw_parts_mut(
                canvas
                    .as_mut_ptr()
                    .add(canvas_base + (dst_row + row) * canvas_stride + dst_col),
                copy_w,
            );
            for (d, s) in dst.iter_mut().zip(src.iter().rev()) {
                *d = *s;
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn clamp_canvas_columns(
    canvas: &mut [u8],
    canvas_base: usize,
    canvas_stride: usize,
    col: usize,
    row: usize,
    cols: usize,
    rows: usize,
    val: u8,
) {
    for r in row..row + rows {
        let start = canvas_base + r * canvas_stride + col;
        if start + cols <= canvas.len() {
            canvas[start..start + cols].fill(val);
        }
    }
}

fn decoder_loop(sink: Arc<CameraOutput>, rx: Receiver<Vec<u8>>) -> Result<(), String> {
    static FFMPEG_INIT: Once = Once::new();
    FFMPEG_INIT.call_once(|| {
        let _ = ffmpeg::init();
    });

    let codec = unsafe { ffi::avcodec_find_decoder(ffi::AVCodecID::AV_CODEC_ID_H264) };
    if codec.is_null() {
        return Err("H.264 decoder not found in ffmpeg".into());
    }

    let ctx = unsafe { ffi::avcodec_alloc_context3(codec) };
    if ctx.is_null() {
        return Err("avcodec_alloc_context3 failed".into());
    }

    let ret = unsafe { ffi::avcodec_open2(ctx, codec, std::ptr::null_mut()) };
    if ret < 0 {
        unsafe { ffi::avcodec_free_context(&mut (ctx as *mut _)) };
        return Err(format!("avcodec_open2 failed: {ret}"));
    }

    let pkt = unsafe { ffi::av_packet_alloc() };
    let frame = unsafe { ffi::av_frame_alloc() };
    let scale_frame = unsafe { ffi::av_frame_alloc() };

    if pkt.is_null() || frame.is_null() || scale_frame.is_null() {
        unsafe {
            if !pkt.is_null() {
                ffi::av_packet_free(&mut (pkt as *mut _));
            }
            if !frame.is_null() {
                ffi::av_frame_free(&mut (frame as *mut _));
            }
            if !scale_frame.is_null() {
                ffi::av_frame_free(&mut (scale_frame as *mut _));
            }
            ffi::avcodec_free_context(&mut (ctx as *mut _));
        }
        return Err("av_alloc failed".into());
    }

    let mut sws_ctx: *mut ffi::SwsContext = std::ptr::null_mut();
    let mut sws_ctx_sig: Option<(i32, i32, i32)> = None;
    let mut scale_frame_dims: (i32, i32) = (0, 0);

    let out_w = OUTPUT_WIDTH;
    let out_h = OUTPUT_HEIGHT;
    let out_w_u = out_w as usize;
    let out_h_u = out_h as usize;

    let canvas_total = out_w_u * out_h_u * 3 / 2;
    let y_plane_size = out_w_u * out_h_u;
    let uv_plane_size = out_w_u * out_h_u / 4;
    let u_plane_off = y_plane_size;
    let v_plane_off = y_plane_size + uv_plane_size;
    let y_canvas_stride = out_w_u;
    let uv_canvas_stride = out_w_u / 2;

    let mut canvas = vec![0u8; canvas_total];

    for mut frame_data in rx.iter() {
        // Drop queued older frames if decoding fell behind so latency stays low.
        while let Ok(newer) = rx.try_recv() {
            frame_data = newer;
        }

        let Some(packet_size) = ffmpeg_packet_size(frame_data.len()) else {
            continue;
        };

        unsafe {
            (*pkt).data = frame_data.as_ptr().cast_mut();
            (*pkt).size = packet_size;

            if ffi::avcodec_send_packet(ctx, pkt) < 0 {
                continue;
            }

            loop {
                let ret = ffi::avcodec_receive_frame(ctx, frame);
                if ret == ffi::AVERROR(libc::EAGAIN) || ret == ffi::AVERROR_EOF || ret < 0 {
                    break;
                }

                let crop_ret = ffi::av_frame_apply_cropping(frame, 0);
                let w = (*frame).width;
                let h = (*frame).height;
                if crop_ret < 0 || !has_valid_frame_dimensions(w, h) {
                    ffi::av_frame_unref(frame);
                    continue;
                }

                let raw_src_fmt = (*frame).format;
                let yuvj420p = ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P as i32;
                let yuv420p = ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
                let yuvj422p = ffi::AVPixelFormat::AV_PIX_FMT_YUVJ422P as i32;
                let yuv422p = ffi::AVPixelFormat::AV_PIX_FMT_YUV422P as i32;
                let yuvj444p = ffi::AVPixelFormat::AV_PIX_FMT_YUVJ444P as i32;
                let yuv444p = ffi::AVPixelFormat::AV_PIX_FMT_YUV444P as i32;

                let (src_fmt, src_full_range) = if raw_src_fmt == yuvj420p {
                    (yuv420p, 1i32)
                } else if raw_src_fmt == yuvj422p {
                    (yuv422p, 1i32)
                } else if raw_src_fmt == yuvj444p {
                    (yuv444p, 1i32)
                } else {
                    (raw_src_fmt, 0i32)
                };

                let (inner_w, inner_h, off_x, off_y) = compute_letterbox_rect(w, h, out_w, out_h);

                fill_plane_margins(
                    &mut canvas[..y_plane_size],
                    y_canvas_stride,
                    out_h_u,
                    off_x as usize,
                    off_y as usize,
                    inner_w as usize,
                    inner_h as usize,
                    16,
                );
                fill_plane_margins(
                    &mut canvas[u_plane_off..v_plane_off],
                    uv_canvas_stride,
                    out_h_u / 2,
                    off_x as usize / 2,
                    off_y as usize / 2,
                    inner_w as usize / 2,
                    inner_h as usize / 2,
                    128,
                );
                fill_plane_margins(
                    &mut canvas[v_plane_off..],
                    uv_canvas_stride,
                    out_h_u / 2,
                    off_x as usize / 2,
                    off_y as usize / 2,
                    inner_w as usize / 2,
                    inner_h as usize / 2,
                    128,
                );

                let is_identity = w == inner_w && h == inner_h && src_fmt == yuv420p;

                let copied = if is_identity {
                    copy_plane_mirrored(
                        &mut canvas,
                        0,
                        y_canvas_stride,
                        off_x as usize,
                        off_y as usize,
                        (*frame).data[0],
                        (*frame).linesize[0],
                        w as usize,
                        h as usize,
                    ) && copy_plane_mirrored(
                        &mut canvas,
                        u_plane_off,
                        uv_canvas_stride,
                        (off_x / 2) as usize,
                        (off_y / 2) as usize,
                        (*frame).data[1],
                        (*frame).linesize[1],
                        (w / 2) as usize,
                        (h / 2) as usize,
                    ) && copy_plane_mirrored(
                        &mut canvas,
                        v_plane_off,
                        uv_canvas_stride,
                        (off_x / 2) as usize,
                        (off_y / 2) as usize,
                        (*frame).data[2],
                        (*frame).linesize[2],
                        (w / 2) as usize,
                        (h / 2) as usize,
                    )
                } else {
                    let dst_fmt = ffi::AVPixelFormat::AV_PIX_FMT_YUV420P;
                    let sig = (w, h, src_fmt);
                    if sws_ctx_sig != Some(sig) {
                        sws_ctx_sig = Some(sig);
                        const SWS_FAST_BILINEAR: i32 = 1;
                        sws_ctx = ffi::sws_getCachedContext(
                            sws_ctx,
                            w,
                            h,
                            std::mem::transmute::<i32, ffi::AVPixelFormat>(src_fmt),
                            inner_w,
                            inner_h,
                            dst_fmt,
                            SWS_FAST_BILINEAR,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null(),
                        );
                        if sws_ctx.is_null() {
                            ffi::av_frame_unref(frame);
                            continue;
                        }
                        let coeffs = ffi::sws_getCoefficients(ffi::SWS_CS_ITU601);
                        ffi::sws_setColorspaceDetails(
                            sws_ctx,
                            coeffs,
                            src_full_range,
                            coeffs,
                            0,
                            0,
                            1 << 16,
                            1 << 16,
                        );
                    }

                    if (inner_w, inner_h) != scale_frame_dims {
                        ffi::av_frame_unref(scale_frame);
                        (*scale_frame).format = dst_fmt as i32;
                        (*scale_frame).width = inner_w;
                        (*scale_frame).height = inner_h;
                        if ffi::av_frame_get_buffer(scale_frame, 0) < 0 {
                            ffi::av_frame_unref(frame);
                            continue;
                        }
                        scale_frame_dims = (inner_w, inner_h);
                    }

                    ffi::sws_scale(
                        sws_ctx,
                        (*frame).data.as_ptr() as *const *const u8,
                        (*frame).linesize.as_ptr(),
                        0,
                        h,
                        (*scale_frame).data.as_ptr() as *mut *mut u8,
                        (*scale_frame).linesize.as_ptr(),
                    );

                    let s_w = inner_w as usize;
                    let s_h = inner_h as usize;
                    copy_plane_mirrored(
                        &mut canvas,
                        0,
                        y_canvas_stride,
                        off_x as usize,
                        off_y as usize,
                        (*scale_frame).data[0],
                        (*scale_frame).linesize[0],
                        s_w,
                        s_h,
                    ) && copy_plane_mirrored(
                        &mut canvas,
                        u_plane_off,
                        uv_canvas_stride,
                        (off_x / 2) as usize,
                        (off_y / 2) as usize,
                        (*scale_frame).data[1],
                        (*scale_frame).linesize[1],
                        s_w / 2,
                        s_h / 2,
                    ) && copy_plane_mirrored(
                        &mut canvas,
                        v_plane_off,
                        uv_canvas_stride,
                        (off_x / 2) as usize,
                        (off_y / 2) as usize,
                        (*scale_frame).data[2],
                        (*scale_frame).linesize[2],
                        s_w / 2,
                        s_h / 2,
                    )
                };

                if !copied {
                    ffi::av_frame_unref(frame);
                    continue;
                }

                // Neutralize the 2 leftmost chroma columns to mask Android NV12
                // right-edge chroma artifacts after mirroring.
                for plane_base in [u_plane_off, v_plane_off] {
                    clamp_canvas_columns(
                        &mut canvas,
                        plane_base,
                        uv_canvas_stride,
                        (off_x / 2) as usize,
                        (off_y / 2) as usize,
                        2,
                        (inner_h / 2) as usize,
                        128,
                    );
                }

                sink.write_i420(&canvas[..canvas_total]);
                ffi::av_frame_unref(frame);
            }
        }
    }

    unsafe {
        if !sws_ctx.is_null() {
            ffi::sws_freeContext(sws_ctx);
        }
        ffi::av_frame_free(&mut (frame as *mut _));
        ffi::av_frame_free(&mut (scale_frame as *mut _));
        ffi::av_packet_free(&mut (pkt as *mut _));
        ffi::avcodec_free_context(&mut (ctx as *mut _));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_create_is_opt_in_and_survives_restart() {
        let config = tempfile::tempdir().unwrap();
        let path = config.path().join("camera_auto_load");
        assert!(!auto_create_enabled(&path));
        for enabled in [true, false] {
            save_auto_create(&path, enabled).unwrap();
            assert_eq!(auto_create_enabled(&path), enabled);
        }
    }

    #[test]
    fn pipewire_permits_creation_and_retry_without_losing_the_source() {
        let camera = CameraHandle::new();
        camera.set_pipewire_ready();
        camera.set_source_peer(Some(PeerId([1; 32])));
        let before = camera.state();
        let mut updates = camera.watch();
        camera.request_loopback();
        assert!(updates.borrow_and_update().creating_loopback);
        camera.request_loopback();
        assert!(!updates.has_changed().unwrap());
        camera.finish_loopback(Err("cancelled".into()));
        assert_eq!(camera.state().loopback_device, before.loopback_device);
        assert_eq!(camera.state().loopback_error.as_deref(), Some("cancelled"));
        camera.request_loopback();
        assert!(camera.state().creating_loopback);
        camera.finish_loopback(Ok("/dev/video42".into()));
        camera.request_loopback();
        let after = camera.state();
        assert!(after.has_v4l2());
        assert!(!after.creating_loopback);
        assert!(after.loopback_error.is_none());
        assert_eq!(after.source_peer, before.source_peer);
        assert!(diff_camera_controls(&before, &after).is_empty());
    }

    #[test]
    fn switching_outputs_redirects_the_next_frame() {
        let output = CameraOutput::default();
        let first = tempfile::NamedTempFile::new().unwrap();
        let second = tempfile::NamedTempFile::new().unwrap();
        output.replace(CameraFrameSink::V4l2(first.reopen().unwrap().into()));
        output.write_i420(&[1; 6]);
        output.replace(CameraFrameSink::V4l2(second.reopen().unwrap().into()));
        output.write_i420(&[2; 6]);
        assert_eq!(fs::read(first.path()).unwrap(), [1; 6]);
        assert_eq!(fs::read(second.path()).unwrap(), [2; 6]);
        assert_eq!(output.decoded.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_refused_start_deselects_the_phone_and_says_why() {
        let camera = CameraHandle::new();
        let (phone, other) = (PeerId([1; 32]), PeerId([2; 32]));
        let status = |state: V2CameraState, reason: &str| CameraStatus {
            state: state as i32,
            failure_reason: reason.into(),
            ..Default::default()
        };
        camera.set_source_peer(Some(phone));
        apply_phone_status(&camera, other, status(V2CameraState::Failed, "busy"));
        assert_eq!(camera.state().source_peer, Some(phone));
        assert_eq!(camera.state().stream_error, None);

        apply_phone_status(&camera, phone, status(V2CameraState::Failed, "Open the Camera page"));
        assert_eq!(camera.state().source_peer, None);
        assert_eq!(camera.state().stream_error, Some((phone, "Open the Camera page".into())));

        apply_phone_status(&camera, phone, status(V2CameraState::Starting, ""));
        assert_eq!(camera.state().stream_error, None);

        // Phones older than 2.1 send no reason.
        apply_phone_status(&camera, phone, status(V2CameraState::Failed, ""));
        assert!(camera.state().stream_error.is_some_and(|(_, reason)| !reason.is_empty()));
    }

    #[test]
    fn measured_rate_does_not_change_stream_settings() {
        let camera = CameraHandle::new();
        let before = camera.state();
        camera.set_decoded_fps(23);
        assert_eq!(camera.state().decoded_fps, 23);
        assert!(diff_camera_controls(&before, &camera.state()).is_empty());
        camera.set_decoded_fps(0);
        assert_eq!(camera.state(), before);
    }

    #[test]
    fn parse_video_device_number_accepts_valid_names() {
        assert_eq!(parse_video_device_number("video0"), Some(0));
        assert_eq!(parse_video_device_number("video42"), Some(42));
        assert_eq!(parse_video_device_number("video"), None);
        assert_eq!(parse_video_device_number("video42a"), None);
        assert_eq!(parse_video_device_number("vbi0"), None);
    }

    #[test]
    fn compute_letterbox_rect_preserves_even_alignment() {
        // Exact 16:9 match -> full canvas
        assert_eq!(compute_letterbox_rect(1280, 720, 1280, 720), (1280, 720, 0, 0));
        // Portrait 9:16 -> pillarboxed with even offsets
        let (w, h, ox, oy) = compute_letterbox_rect(720, 1280, 1280, 720);
        assert_eq!(h, 720);
        assert_eq!(oy, 0);
        assert_eq!(w % 2, 0);
        assert_eq!(ox % 2, 0);
        assert!(w < 1280);
    }

    #[test]
    fn diff_camera_controls_emits_only_changed_fields() {
        let prev = CameraState {
            loopback_device: None,
            source_peer: None,
            fps: 30,
            bitrate_kbps: 6_000,
            zoom: 1.0,
            exposure: 0,
            torch: false,
            ..Default::default()
        };
        assert!(diff_camera_controls(&prev, &prev).is_empty());

        let next = CameraState {
            fps: 60,
            torch: true,
            zoom: 2.0,
            exposure: -2,
            ..prev.clone()
        };
        let controls = diff_camera_controls(&prev, &next);
        assert_eq!(controls.len(), 4);
        assert_eq!(controls[0].kind, CameraControlKind::SetStreamParams as i32);
        assert_eq!(controls[0].fps, 60);
        assert_eq!(controls[0].bitrate_kbps, 6_000);
        assert_eq!(controls[1].kind, CameraControlKind::SetTorch as i32);
        assert!(controls[1].torch_enabled);
        assert_eq!(controls[2].kind, CameraControlKind::SetZoomRatio as i32);
        assert!((controls[2].zoom_ratio - 2.0).abs() < f32::EPSILON);
        assert_eq!(controls[3].kind, CameraControlKind::SetExposure as i32);
        assert_eq!(controls[3].exposure, -2);
    }

    #[test]
    fn ffmpeg_packet_size_bounds() {
        assert_eq!(ffmpeg_packet_size(0), Some(0));
        assert_eq!(ffmpeg_packet_size(i32::MAX as usize), Some(i32::MAX));
        assert_eq!(ffmpeg_packet_size(i32::MAX as usize + 1), None);
    }

    #[test]
    fn frame_dimensions_must_be_positive() {
        assert!(has_valid_frame_dimensions(1280, 720));
        assert!(!has_valid_frame_dimensions(0, 720));
        assert!(!has_valid_frame_dimensions(1280, -1));
    }
}
