use std::path::PathBuf;

use anchor_sdk::PeerId;
use tokio::sync::watch;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraState {
    pub loopback_device: Option<PathBuf>,
    pub creating_loopback: bool,
    pub loopback_error: Option<String>,
    pub decoded_fps: u32,
    pub source_peer: Option<PeerId>,
    pub stream_error: Option<(PeerId, String)>,
    pub switch_request: Option<(PeerId, u64)>,
    pub mirrored: bool,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub zoom: f32,
    pub exposure: i32,
    pub torch: bool,
}

#[derive(Clone)]
pub struct CameraHandle {
    state_tx: watch::Sender<CameraState>,
    state_rx: watch::Receiver<CameraState>,
}

impl CameraHandle {
    pub fn new() -> Self {
        let (state_tx, state_rx) = watch::channel(CameraState {
            fps: 30,
            bitrate_kbps: 6_000,
            zoom: 1.0,
            mirrored: true,
            ..Default::default()
        });
        Self { state_tx, state_rx }
    }

    pub fn state(&self) -> CameraState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<CameraState> {
        self.state_rx.clone()
    }

    pub fn set_source_peer(&self, peer: Option<PeerId>) {
        self.state_tx.send_modify(|s| {
            s.source_peer = peer;
            s.stream_error = None;
            s.decoded_fps = 0;
        });
    }

    pub fn end_stream(&self, peer: PeerId, reason: Option<String>) {
        self.state_tx.send_if_modified(|s| {
            if s.source_peer.is_some_and(|selected| selected != peer) {
                return false;
            }
            if s.source_peer.is_none() && reason.is_none() {
                return false;
            }
            s.source_peer = None;
            s.decoded_fps = 0;
            s.stream_error = reason.map(|message| (peer, message));
            true
        });
    }

    pub fn clear_stream_error(&self, peer: PeerId) {
        self.state_tx.send_if_modified(|s| {
            if s.stream_error.as_ref().is_some_and(|(p, _)| *p == peer) {
                s.stream_error = None;
                return true;
            }
            false
        });
    }

    pub fn switch_camera(&self, peer: PeerId) {
        self.state_tx.send_modify(|s| {
            let seq = s.switch_request.map_or(1, |(_, n)| n.wrapping_add(1));
            s.switch_request = Some((peer, seq));
        });
    }

    pub fn set_mirrored(&self, mirrored: bool) {
        self.state_tx.send_modify(|s| s.mirrored = mirrored);
    }

    pub fn set_stream_params(&self, fps: u32, bitrate_kbps: u32) {
        self.state_tx.send_modify(|s| {
            s.fps = fps;
            s.bitrate_kbps = bitrate_kbps;
        });
    }

    pub fn set_torch(&self, enabled: bool) {
        self.state_tx.send_modify(|s| s.torch = enabled);
    }

    pub fn request_loopback(&self) {
        self.state_tx.send_if_modified(|s| {
            if s.creating_loopback || s.has_v4l2() {
                return false;
            }
            s.creating_loopback = true;
            s.loopback_error = None;
            true
        });
    }

    pub fn set_pipewire_ready(&self) {
        self.state_tx.send_modify(|s| {
            s.loopback_device = Some("pipewire://anchor_camera".into());
        });
    }

    pub fn finish_loopback(&self, result: Result<PathBuf, String>) {
        self.state_tx.send_modify(|s| {
            s.creating_loopback = false;
            match result {
                Ok(path) => {
                    s.loopback_device = Some(path);
                    s.loopback_error = None;
                }
                Err(error) => s.loopback_error = Some(error),
            }
        });
    }

    pub fn set_decoded_fps(&self, fps: u32) {
        self.state_tx.send_if_modified(|s| {
            let changed = s.decoded_fps != fps;
            s.decoded_fps = fps;
            changed
        });
    }
}

impl CameraState {
    pub fn has_v4l2(&self) -> bool {
        self.loopback_device.as_ref().is_some_and(|p| p.starts_with("/dev"))
    }
}

impl Default for CameraHandle {
    fn default() -> Self {
        Self::new()
    }
}
