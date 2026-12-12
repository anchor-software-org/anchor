use tokio::sync::watch;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvironmentCapabilities {
    pub compositor: String,
    pub screen_sharing: bool,
    pub virtual_displays: bool,
    pub pointer_input: bool,
    pub keyboard_input: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkPriorityPolicy {
    UsbFirst,
    WifiFirst,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopSettings {
    pub link_priority: LinkPriorityPolicy,
    pub encode_fps: u32,
    pub encode_bitrate_mbps: u32,
    pub batch_display_datagrams: bool,
    pub rate_control: String,
    pub split_gpu_vpp: bool,
    pub mdns_discovery: bool,
    pub usb_probe_discovery: bool,
    pub camera_auto_load: bool,
    pub bt_auto_route_audio: bool,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            link_priority: LinkPriorityPolicy::UsbFirst,
            encode_fps: 60,
            encode_bitrate_mbps: 20,
            batch_display_datagrams: true,
            rate_control: "VBR".into(),
            split_gpu_vpp: true,
            mdns_discovery: true,
            usb_probe_discovery: true,
            camera_auto_load: false,
            bt_auto_route_audio: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemState {
    pub env: EnvironmentCapabilities,
    pub settings: DesktopSettings,
    pub logs: Vec<String>,
}

#[derive(Clone)]
pub struct SystemHandle {
    state_tx: watch::Sender<SystemState>,
    state_rx: watch::Receiver<SystemState>,
}

impl SystemHandle {
    pub fn new(env: EnvironmentCapabilities) -> Self {
        let (state_tx, state_rx) = watch::channel(SystemState {
            env,
            settings: DesktopSettings::default(),
            logs: Vec::new(),
        });
        Self { state_tx, state_rx }
    }

    pub fn update_settings(&self, f: impl FnOnce(&mut DesktopSettings)) {
        self.state_tx.send_modify(|s| f(&mut s.settings));
    }

    pub fn state(&self) -> SystemState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<SystemState> {
        self.state_rx.clone()
    }

    pub fn push_log(&self, line: impl Into<String>) {
        self.state_tx.send_modify(|s| {
            s.logs.push(line.into());
            if s.logs.len() > 500 {
                let excess = s.logs.len() - 500;
                s.logs.drain(0..excess);
            }
        });
    }

    pub fn clear_logs(&self) {
        self.state_tx.send_modify(|s| s.logs.clear());
    }
}
