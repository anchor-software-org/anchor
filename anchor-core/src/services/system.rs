use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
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
    pub audio_bridge: CapabilityStatus,
}

impl EnvironmentCapabilities {
    pub fn compositor_label(&self) -> &str {
        self.session.display_name()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkPriorityPolicy {
    UsbFirst,
    WifiFirst,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

/// Which `anchor <command>` requests a running Anchor accepts. Each level
/// includes the ones before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliAccess {
    #[default]
    Off,
    Basic,
}

/// `anchor settings` can change every field here. Add those that give programs
/// more access to `WINDOW_ONLY` in anchor-desktop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopSettings {
    pub link_priority: LinkPriorityPolicy,
    pub encode_fps: u32,
    pub encode_bitrate_mbps: u32,
    pub batch_display_datagrams: bool,
    pub rate_control: String,
    pub mdns_discovery: bool,
    pub usb_probe_discovery: bool,
    pub camera_auto_load: bool,
    pub bt_auto_route_audio: bool,
    pub window_controls: WindowControlsMode,
    pub community_extensions: bool,
    pub cli_access: CliAccess,
    /// Largest file this PC accepts, in GiB.
    pub max_receive_gib: u32,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            link_priority: LinkPriorityPolicy::UsbFirst,
            encode_fps: 60,
            encode_bitrate_mbps: 20,
            batch_display_datagrams: true,
            rate_control: "VBR".into(),
            mdns_discovery: true,
            usb_probe_discovery: true,
            camera_auto_load: false,
            bt_auto_route_audio: false,
            window_controls: WindowControlsMode::Auto,
            community_extensions: false,
            cli_access: CliAccess::Off,
            max_receive_gib: 5,
        }
    }
}

impl DesktopSettings {
    /// Every setting by its name in settings.json. New fields need no extra code.
    pub fn values(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(values)) => values,
            _ => unreachable!("settings are a JSON object"),
        }
    }

    /// These settings with one changed, or why it can't be.
    fn with(&self, name: &str, value: Value) -> Result<Self, String> {
        let mut values = self.values();
        *values.get_mut(name).ok_or_else(|| no_setting(name))? = value;
        let changed: Self =
            serde_json::from_value(Value::Object(values)).map_err(|e| format!("{name}: {e}"))?;
        changed.check()?;
        Ok(changed)
    }

    fn from_json(text: &str) -> Result<(Self, Vec<String>), serde_json::Error> {
        let saved: Map<String, Value> = serde_json::from_str(text)?;
        let mut settings = Self::default();
        let mut ignored = Vec::new();
        for (name, value) in saved {
            match settings.with(&name, value) {
                Ok(changed) => settings = changed,
                Err(_) => ignored.push(name),
            }
        }
        Ok((settings, ignored))
    }

    fn check(&self) -> Result<(), String> {
        if !(15..=120).contains(&self.encode_fps) {
            return Err("encode_fps must be from 15 to 120".into());
        }
        if !(2..=60).contains(&self.encode_bitrate_mbps) {
            return Err("encode_bitrate_mbps must be from 2 to 60".into());
        }
        if !matches!(self.rate_control.as_str(), "VBR" | "CBR") {
            return Err("rate_control must be VBR or CBR".into());
        }
        if !(1..=1024).contains(&self.max_receive_gib) {
            return Err("max_receive_gib must be from 1 to 1024".into());
        }
        Ok(())
    }

    pub fn max_receive_bytes(&self) -> u64 {
        u64::from(self.max_receive_gib) << 30
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension("json.tmp");
        fs::write(&temp, serde_json::to_string_pretty(self)? + "\n")?;
        fs::rename(&temp, path)
    }
}

pub fn no_setting(name: &str) -> String {
    format!("There is no setting called \"{name}\"")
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
    settings_path: Arc<Mutex<Option<PathBuf>>>,
    print_logs: Arc<AtomicBool>,
}

impl SystemHandle {
    pub fn new(env: EnvironmentCapabilities) -> Self {
        let (state_tx, state_rx) = watch::channel(SystemState {
            env,
            settings: DesktopSettings::default(),
            logs: Vec::new(),
        });
        Self {
            state_tx,
            state_rx,
            settings_path: Arc::default(),
            print_logs: Arc::default(),
        }
    }

    pub fn update_settings(&self, f: impl FnOnce(&mut DesktopSettings)) {
        let path = self.settings_path.lock().unwrap();
        let before = self.state().settings;
        self.state_tx.send_modify(|s| f(&mut s.settings));
        let after = self.state().settings;
        if after != before
            && let Some(path) = path.as_deref()
            && let Err(err) = after.save(path)
        {
            self.push_log(format!("settings: cannot save {}: {err}", path.display()));
        }
    }

    /// Save and apply one setting by its name in settings.json. Nothing changes
    /// if it can't be saved.
    pub fn set_setting(&self, name: &str, value: Value) -> Result<(), String> {
        let path = self.settings_path.lock().unwrap();
        let changed = self.state().settings.with(name, value)?;
        let path = path.as_deref().ok_or("Settings can't be saved. See Anchor's log.")?;
        changed
            .save(path)
            .map_err(|err| format!("Cannot save {}: {err}", path.display()))?;
        self.state_tx.send_modify(|s| s.settings = changed);
        Ok(())
    }

    pub fn load_settings(&self, path: PathBuf) {
        let mut slot = self.settings_path.lock().unwrap();
        // Follow links, so saving doesn't replace a linked dotfile.
        let path = path.canonicalize().unwrap_or(path);
        match fs::read(&path) {
            Ok(bytes) => {
                match DesktopSettings::from_json(&String::from_utf8_lossy(&bytes)) {
                    Ok((settings, ignored)) => {
                        self.state_tx.send_modify(|s| s.settings = settings);
                        if !ignored.is_empty() {
                            self.push_log(format!(
                                "settings: ignored unknown or invalid values: {}",
                                ignored.join(", ")
                            ));
                        }
                    }
                    Err(err) => {
                        let broken = path.with_extension("json.broken");
                        self.push_log(format!("settings: using defaults, invalid JSON: {err}"));
                        if let Err(err) = fs::rename(&path, &broken) {
                            // Never overwrite a file we could neither read nor keep.
                            self.push_log(format!("settings: changes won't be saved: {err}"));
                            return;
                        }
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                self.push_log(format!(
                    "settings: cannot read {}, changes won't be saved: {err}",
                    path.display()
                ));
                return;
            }
        }
        *slot = Some(path);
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

    /// Also print each log line, for running without a window to read them in.
    pub fn print_logs(&self) {
        self.print_logs.store(true, Ordering::Relaxed);
    }

    pub fn push_log(&self, line: impl Into<String>) {
        let line = line.into();
        if self.print_logs.load(Ordering::Relaxed) {
            eprintln!("{line}");
        }
        self.state_tx.send_modify(|s| {
            s.logs.push(line);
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

    fn load(text: &str) -> (tempfile::TempDir, SystemHandle) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("settings.json"), text).unwrap();
        let handle = SystemHandle::new(EnvironmentCapabilities::default());
        handle.load_settings(dir.path().join("settings.json"));
        (dir, handle)
    }

    #[test]
    fn settings_load_from_json() {
        let (_dir, handle) =
            load(r#"{"encode_fps": 120, "window_controls": "always", "link_priority": "wifi_first"}"#);
        let expected = DesktopSettings {
            encode_fps: 120,
            window_controls: WindowControlsMode::Always,
            link_priority: LinkPriorityPolicy::WifiFirst,
            ..Default::default()
        };
        assert_eq!(handle.state().settings, expected);
        assert!(handle.state().logs.is_empty());
    }

    #[test]
    fn every_setting_can_be_read_and_changed_by_name() {
        let (dir, handle) = load("{}");
        for (name, value) in DesktopSettings::default().values() {
            assert!(!value.is_array() && !value.is_object() && !value.is_null(), "{name}");
            let other = match &value {
                Value::Bool(on) => Value::Bool(!on),
                Value::Number(n) => (n.as_u64().unwrap() + 1).into(),
                same => same.clone(),
            };
            handle.set_setting(&name, other.clone()).unwrap();
            assert_eq!(handle.state().settings.values()[&name], other, "{name}");
        }
        let saved = fs::read_to_string(dir.path().join("settings.json")).unwrap();
        assert_eq!(DesktopSettings::from_json(&saved).unwrap().0, handle.state().settings);

        let before = handle.state().settings;
        let set = |name, value| handle.set_setting(name, value).unwrap_err();
        assert!(set("nope", true.into()).contains("no setting called \"nope\""));
        assert!(set("encode_fps", 500.into()).contains("15 to 120"));
        assert!(set("link_priority", "bluetooth".into()).contains("wifi_first"));
        assert_eq!(handle.state().settings, before);

        // A failed save is an error every time, and changes nothing.
        let folder = dir.path().join("gone");
        *handle.settings_path.lock().unwrap() = Some(folder.join("settings.json"));
        fs::write(&folder, "").unwrap();
        for _ in 0..2 {
            assert!(set("encode_fps", 30.into()).contains("Cannot save"));
        }
        *handle.settings_path.lock().unwrap() = None;
        assert!(set("encode_fps", 30.into()).contains("can't be saved"));
        assert_eq!(handle.state().settings, before);
    }

    #[test]
    fn one_bad_setting_does_not_reset_the_others() {
        let (_dir, handle) = load(
            r#"{"encode_fps": "fast", "encode_bitrate_mbps": 9000, "rate_control": null,
                "window_controls": "sideways", "from_the_future": 1, "mdns_discovery": false}"#,
        );
        let expected = DesktopSettings {
            mdns_discovery: false,
            ..Default::default()
        };
        assert_eq!(handle.state().settings, expected);
        for name in ["encode_fps", "encode_bitrate_mbps", "rate_control", "window_controls", "from_the_future"] {
            assert!(handle.state().logs[0].contains(name), "{name} not reported");
        }
    }

    #[test]
    fn broken_json_is_kept_and_defaults_are_used() {
        for text in ["", "{\"encode_fps\": 120", "[]", "null", "\0\0\0"] {
            let (dir, handle) = load(text);
            assert_eq!(handle.state().settings, DesktopSettings::default());
            let broken = dir.path().join("settings.json.broken");
            assert_eq!(fs::read_to_string(&broken).unwrap(), text);

            handle.update_settings(|s| s.encode_fps = 30);
            let saved = fs::read_to_string(dir.path().join("settings.json")).unwrap();
            assert_eq!(DesktopSettings::from_json(&saved).unwrap().0.encode_fps, 30);
            assert_eq!(fs::read_to_string(&broken).unwrap(), text);
        }
    }

    #[test]
    fn missing_or_unreadable_settings_use_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let handle = SystemHandle::new(EnvironmentCapabilities::default());
        handle.load_settings(dir.path().join("settings.json"));
        assert_eq!(handle.state().settings, DesktopSettings::default());

        let folder = dir.path().join("folder.json");
        fs::create_dir(&folder).unwrap();
        let handle = SystemHandle::new(EnvironmentCapabilities::default());
        handle.load_settings(folder.clone());
        handle.update_settings(|s| s.encode_fps = 30);
        assert_eq!(handle.state().settings.encode_fps, 30);
        assert!(folder.is_dir());
    }
}
