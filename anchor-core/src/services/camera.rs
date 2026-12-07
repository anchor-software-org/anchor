use std::path::PathBuf;

use anchor_sdk::PeerId;
use tokio::sync::watch;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraState {
    pub loopback_device: Option<PathBuf>,
    pub source_peer: Option<PeerId>,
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
        self.state_tx.send_modify(|s| s.source_peer = peer);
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

    pub fn set_loopback_device(&self, device: Option<PathBuf>) {
        self.state_tx.send_modify(|s| s.loopback_device = device);
    }
}

impl Default for CameraHandle {
    fn default() -> Self {
        Self::new()
    }
}
