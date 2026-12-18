use tokio::sync::watch;

/// Display server session detected on the host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SessionKind {
    Wayland { compositor: String },
    X11,
    #[default]
    Headless,
}

impl SessionKind {
    pub fn display_name(&self) -> &str {
        match self {
            Self::Wayland { compositor } if !compositor.is_empty() => compositor,
            Self::Wayland { .. } => "Wayland",
            Self::X11 => "X11",
            Self::Headless => "Headless",
        }
    }

    pub fn is_wayland(&self) -> bool {
        matches!(self, Self::Wayland { .. })
    }
}

/// Runtime availability of a single host capability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityStatus {
    /// Ready to use immediately via `backend`.
    Available { backend: String },
    /// Supported on this host, but requires user action or consent first
    /// (for example, an XDG Desktop Portal prompt or loading a kernel module).
    NeedsPermission { backend: String, detail: String },
    /// Not usable in the current environment.
    Unavailable { reason: String },
}

impl Default for CapabilityStatus {
    fn default() -> Self {
        Self::Unavailable {
            reason: "not probed".into(),
        }
    }
}

impl CapabilityStatus {
    pub fn available(backend: impl Into<String>) -> Self {
        Self::Available {
            backend: backend.into(),
        }
    }

    pub fn needs_permission(backend: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::NeedsPermission {
            backend: backend.into(),
            detail: detail.into(),
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self::Unavailable {
            reason: reason.into(),
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }

    /// True when the capability can be started now or after a user prompt.
    pub fn is_usable(&self) -> bool {
        matches!(self, Self::Available { .. } | Self::NeedsPermission { .. })
    }

    pub fn backend(&self) -> Option<&str> {
        match self {
            Self::Available { backend } | Self::NeedsPermission { backend, .. } => Some(backend),
            Self::Unavailable { .. } => None,
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Available { .. } => None,
            Self::NeedsPermission { detail, .. } => Some(detail),
            Self::Unavailable { reason } => Some(reason),
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::Available { backend } => format!("available ({backend})"),
            Self::NeedsPermission { backend, detail } => {
                format!("needs permission ({backend}: {detail})")
            }
            Self::Unavailable { reason } => format!("unavailable ({reason})"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvironmentCapabilities {
    pub session: SessionKind,
    pub screen_capture: CapabilityStatus,
    pub virtual_displays: CapabilityStatus,
    pub pointer_input: CapabilityStatus,
    pub keyboard_input: CapabilityStatus,
    pub clipboard: CapabilityStatus,
    pub webcam_sink: CapabilityStatus,
}

impl EnvironmentCapabilities {
    pub fn compositor_label(&self) -> &str {
        self.session.display_name()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkPriorityPolicy {
    UsbFirst,
    WifiFirst,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowControlsMode {
    /// Show in-app minimize/maximize/close buttons automatically when the
    /// compositor does not draw server-side titlebar decorations (e.g. GNOME Wayland).
    #[default]
    Auto,
    /// Always show in-app window buttons in Anchor's top bar.
    Always,
    /// Never show in-app window buttons (rely on WM keybinds or system SSD).
    Never,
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
    pub otp_auto_copy: bool,
    pub window_controls: WindowControlsMode,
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
            otp_auto_copy: true,
            window_controls: WindowControlsMode::Auto,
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

    pub fn update_environment(&self, f: impl FnOnce(&mut EnvironmentCapabilities)) {
        self.state_tx.send_modify(|s| f(&mut s.env));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_status_helpers_distinguish_states() {
        let avail = CapabilityStatus::available("wlr-screencopy");
        assert!(avail.is_available());
        assert!(avail.is_usable());
        assert_eq!(avail.backend(), Some("wlr-screencopy"));
        assert_eq!(avail.detail(), None);
        assert_eq!(avail.summary(), "available (wlr-screencopy)");

        let perm = CapabilityStatus::needs_permission("v4l2loopback", "load kernel module");
        assert!(!perm.is_available());
        assert!(perm.is_usable());
        assert_eq!(perm.backend(), Some("v4l2loopback"));
        assert_eq!(perm.detail(), Some("load kernel module"));

        let unavail = CapabilityStatus::unavailable("missing protocol");
        assert!(!unavail.is_available());
        assert!(!unavail.is_usable());
        assert_eq!(unavail.backend(), None);
        assert_eq!(unavail.detail(), Some("missing protocol"));
    }

    #[test]
    fn system_handle_updates_environment_live() {
        let handle = SystemHandle::new(EnvironmentCapabilities::default());
        assert!(!handle.state().env.screen_capture.is_usable());
        assert_eq!(handle.state().env.compositor_label(), "Headless");

        let rx = handle.watch();
        handle.update_environment(|env| {
            env.session = SessionKind::Wayland {
                compositor: "GNOME".into(),
            };
            env.screen_capture = CapabilityStatus::available("xdg-portal-pipewire");
        });

        let updated = rx.borrow().clone();
        assert_eq!(updated.env.compositor_label(), "GNOME");
        assert_eq!(
            updated.env.screen_capture,
            CapabilityStatus::available("xdg-portal-pipewire")
        );
    }
}
