//! Host environment probing and backend selection for Anchor Desktop.
//!
//! All compositor, protocol, portal, and tool detection flows through one pure
//! data snapshot (`HostProbe`) into a deterministic `BackendSelection` and
//! `PlatformPlan`. Adding support for a new desktop environment (e.g. GNOME
//! PipeWire capture or Hyprland virtual outputs) only requires adding a new
//! backend implementation and updating `BackendSelection::from_probe` +
//! `PlatformPlan::from_probe`.

use std::{
    env,
    path::Path,
    process::Command,
    sync::Arc,
};

use anchor_core::{
    CapabilityStatus, EnvironmentCapabilities, OutputBackend, OutputId, OutputInfo, SessionKind,
};
use anchor_sdk::{
    calls, camera as sdk_camera, clipboard, commands, device, files, input, media, notifications,
    screen, sms, ui, v2,
};
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{
        wl_output::{self, WlOutput},
        wl_registry::{self, WlRegistry},
    },
};

use crate::{
    anchorwayland::{
        capture_backend::CaptureBackend,
        input::{InputBackend, WaylandInput},
        screencopy::WaylandScreencopyBackend,
    },
    platform::{
        camera,
        hyprland::HyprlandOutputBackend,
        portal::{
            PipeWireLib, PortalCaptureBackend, PortalOutputBackend, PortalRemoteDesktopInput,
            PortalSessionManager,
        },
        sway::SwayOutputBackend,
    },
};

/// Factory that creates a fresh screen capture backend when a stream starts.
pub type CaptureFactory = Arc<dyn Fn() -> Box<dyn CaptureBackend> + Send + Sync>;

/// Factory that creates an input-injection backend on the dedicated input OS thread.
pub type InputFactory =
    Arc<dyn Fn() -> Result<Box<dyn InputBackend>, String> + Send + Sync>;

/// Wayland protocol globals discovered in a single registry roundtrip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaylandGlobals {
    pub wlr_screencopy: bool,
    pub linux_dmabuf: bool,
    pub wl_shm: bool,
    pub wlr_virtual_pointer: bool,
    pub virtual_keyboard: bool,
    pub ext_data_control: bool,
    pub wlr_data_control: bool,
    pub wl_outputs: u32,
}

/// Relevant XDG Desktop Portal interfaces discovered on the session D-Bus.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortalGlobals {
    pub screencast: bool,
    pub remote_desktop: bool,
    pub clipboard: bool,
}

/// External Linux tools / kernel / runtime libraries available on the host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolPresence {
    pub swaymsg: bool,
    pub hyprctl: bool,
    pub v4l2loopback_device: bool,
    pub pkexec: bool,
    pub pipewire_lib: bool,
}

/// Read-only snapshot of the host environment gathered once at startup.
///
/// Kept as plain data so backend selection and capability reporting for every
/// compositor (Sway, Hyprland, GNOME, KDE, X11, headless) can be unit-tested
/// without a live display server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostProbe {
    pub session: SessionKind,
    pub has_sway_socket: bool,
    pub has_hyprland_sig: bool,
    pub has_x11_display: bool,
    pub wayland: Option<WaylandGlobals>,
    pub portals: PortalGlobals,
    pub tools: ToolPresence,
}

impl HostProbe {
    /// Inspect the live host environment. Never panics; missing Wayland/D-Bus
    /// services degrade cleanly to `None` / `false`.
    pub fn detect() -> Self {
        let has_sway_socket = env::var_os("SWAYSOCK").is_some_and(|v| !v.is_empty());
        let has_hyprland_sig =
            env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some_and(|v| !v.is_empty());
        let has_x11_display = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        let wayland_display = env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let session_type = env::var("XDG_SESSION_TYPE").unwrap_or_default();
        let desktop_name = env::var("XDG_CURRENT_DESKTOP")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| has_sway_socket.then(|| "sway".to_string()))
            .or_else(|| has_hyprland_sig.then(|| "Hyprland".to_string()))
            .unwrap_or_default();

        let wayland = if wayland_display || session_type.eq_ignore_ascii_case("wayland") {
            probe_wayland_globals()
        } else {
            None
        };

        let session = if wayland.is_some()
            || wayland_display
            || session_type.eq_ignore_ascii_case("wayland")
        {
            SessionKind::Wayland {
                compositor: desktop_name,
            }
        } else if has_x11_display || session_type.eq_ignore_ascii_case("x11") {
            SessionKind::X11
        } else {
            SessionKind::Headless
        };

        let portals = probe_xdg_portals();
        let tools = ToolPresence {
            swaymsg: find_in_path("swaymsg"),
            hyprctl: find_in_path("hyprctl"),
            v4l2loopback_device: camera::detect_loopback_device().is_some(),
            pkexec: find_in_path("pkexec"),
            pipewire_lib: PipeWireLib::is_available(),
        };

        Self {
            session,
            has_sway_socket,
            has_hyprland_sig,
            has_x11_display,
            wayland,
            portals,
            tools,
        }
    }
}

/// Chosen screen-capture strategy for the probed host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureChoice {
    WlrScreencopy { dmabuf: bool },
    /// XDG Desktop Portal ScreenCast + dynamic `libpipewire-0.3.so.0` capture.
    PortalPipeWire,
    None,
}

/// Chosen output enumeration / virtual display strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputChoice {
    Sway,
    Hyprland,
    /// XDG Desktop Portal ScreenCast outputs + virtual monitors (GNOME / KDE).
    Portal,
    /// Generic `wl_output` enumeration for other Wayland compositors.
    WaylandReadOnly,
    Null,
}

/// Chosen remote pointer/keyboard injection strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputChoice {
    WlrVirtualInput { keyboard: bool },
    /// XDG Desktop Portal RemoteDesktop input over session D-Bus (GNOME / KDE).
    PortalRemoteDesktop,
    None,
}

/// Chosen desktop clipboard sync strategy (backed by in-process `anchor-wl-clipboard`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardChoice {
    AnchorWlClipboard { protocol: &'static str },
    None,
}

/// Chosen window hide/show behavior for the desktop shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControlChoice {
    SwayScratchpad,
    Generic,
}

/// Pure, inspectable backend decision derived from a `HostProbe`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendSelection {
    pub capture: CaptureChoice,
    pub outputs: OutputChoice,
    pub input: InputChoice,
    pub clipboard: ClipboardChoice,
    pub window_control: WindowControlChoice,
}

impl BackendSelection {
    pub fn from_probe(probe: &HostProbe) -> Self {
        let capture = select_capture(probe);
        let outputs = select_outputs(probe);
        let input = select_input(probe);
        let clipboard = select_clipboard(probe);
        let window_control = if probe.has_sway_socket && probe.tools.swaymsg {
            WindowControlChoice::SwayScratchpad
        } else {
            WindowControlChoice::Generic
        };

        Self {
            capture,
            outputs,
            input,
            clipboard,
            window_control,
        }
    }

    /// Derive honest user-facing `EnvironmentCapabilities` from this selection
    /// and the original probe.
    pub fn capabilities(&self, probe: &HostProbe) -> EnvironmentCapabilities {
        EnvironmentCapabilities {
            session: probe.session.clone(),
            screen_capture: self.screen_capture_status(probe),
            virtual_displays: self.virtual_display_status(probe),
            pointer_input: self.pointer_input_status(probe),
            keyboard_input: self.keyboard_input_status(probe),
            clipboard: self.clipboard_status(probe),
            webcam_sink: webcam_status(probe),
        }
    }

    fn screen_capture_status(&self, probe: &HostProbe) -> CapabilityStatus {
        match self.capture {
            CaptureChoice::WlrScreencopy { dmabuf: true } => {
                CapabilityStatus::available("wlr-screencopy (DMA-BUF)")
            }
            CaptureChoice::WlrScreencopy { dmabuf: false } => {
                CapabilityStatus::available("wlr-screencopy (wl_shm)")
            }
            CaptureChoice::PortalPipeWire => CapabilityStatus::needs_permission(
                "xdg-portal + PipeWire",
                "grant screen share permission on first connect",
            ),
            CaptureChoice::None => match &probe.session {
                SessionKind::Wayland { .. } => {
                    if probe.portals.screencast && !probe.tools.pipewire_lib {
                        CapabilityStatus::unavailable(
                            "XDG ScreenCast portal detected, but libpipewire-0.3.so.0 was not found",
                        )
                    } else if probe.wayland.is_some() {
                        CapabilityStatus::unavailable(
                            "compositor does not expose zwlr_screencopy_manager_v1 or XDG ScreenCast portal",
                        )
                    } else {
                        CapabilityStatus::unavailable(
                            "could not connect to Wayland display for screen capture",
                        )
                    }
                }
                SessionKind::X11 => {
                    if probe.portals.screencast && !probe.tools.pipewire_lib {
                        CapabilityStatus::unavailable(
                            "XDG ScreenCast portal detected, but libpipewire-0.3.so.0 was not found",
                        )
                    } else {
                        CapabilityStatus::unavailable(
                            "X11 screen capture requires XDG ScreenCast portal + PipeWire",
                        )
                    }
                }
                SessionKind::Headless => {
                    CapabilityStatus::unavailable("no display server detected")
                }
            },
        }
    }

    fn virtual_display_status(&self, probe: &HostProbe) -> CapabilityStatus {
        match self.outputs {
            OutputChoice::Sway => CapabilityStatus::available("swaymsg"),
            OutputChoice::Hyprland => CapabilityStatus::available("hyprctl"),
            OutputChoice::Portal => CapabilityStatus::needs_permission(
                "xdg-portal virtual display",
                "approve virtual display via desktop portal prompt",
            ),
            OutputChoice::WaylandReadOnly => CapabilityStatus::unavailable(format!(
                "{} does not support creating virtual displays (physical mirroring is available)",
                probe.session.display_name()
            )),
            OutputChoice::Null => {
                CapabilityStatus::unavailable("virtual displays require a supported desktop session")
            }
        }
    }

    fn pointer_input_status(&self, probe: &HostProbe) -> CapabilityStatus {
        match self.input {
            InputChoice::WlrVirtualInput { .. } => {
                CapabilityStatus::available("wlr-virtual-pointer")
            }
            InputChoice::PortalRemoteDesktop => CapabilityStatus::needs_permission(
                "xdg-portal RemoteDesktop",
                "grant remote input permission on first connect",
            ),
            InputChoice::None => match &probe.session {
                SessionKind::Wayland { .. } => CapabilityStatus::unavailable(
                    "compositor does not expose zwlr_virtual_pointer_manager_v1 or XDG RemoteDesktop portal",
                ),
                SessionKind::X11 => CapabilityStatus::unavailable(
                    "X11 pointer injection requires XDG RemoteDesktop portal",
                ),
                SessionKind::Headless => {
                    CapabilityStatus::unavailable("no display server detected")
                }
            },
        }
    }

    fn keyboard_input_status(&self, probe: &HostProbe) -> CapabilityStatus {
        match self.input {
            InputChoice::WlrVirtualInput { keyboard: true } => {
                CapabilityStatus::available("zwp-virtual-keyboard")
            }
            InputChoice::WlrVirtualInput { keyboard: false } => CapabilityStatus::unavailable(
                "compositor does not expose zwp_virtual_keyboard_manager_v1",
            ),
            InputChoice::PortalRemoteDesktop => CapabilityStatus::needs_permission(
                "xdg-portal RemoteDesktop",
                "grant remote keyboard permission on first connect",
            ),
            InputChoice::None => match &probe.session {
                SessionKind::Wayland { .. } => CapabilityStatus::unavailable(
                    "compositor does not expose zwp_virtual_keyboard_manager_v1 or XDG RemoteDesktop portal",
                ),
                SessionKind::X11 => CapabilityStatus::unavailable(
                    "X11 keyboard injection requires XDG RemoteDesktop portal",
                ),
                SessionKind::Headless => {
                    CapabilityStatus::unavailable("no display server detected")
                }
            },
        }
    }

    fn clipboard_status(&self, probe: &HostProbe) -> CapabilityStatus {
        match self.clipboard {
            ClipboardChoice::AnchorWlClipboard { protocol } => {
                CapabilityStatus::available(format!("anchor-wl-clipboard ({protocol})"))
            }
            ClipboardChoice::None => match &probe.session {
                SessionKind::Wayland { .. } => CapabilityStatus::unavailable(
                    "compositor does not expose Wayland data-control and XWayland DISPLAY is not set",
                ),
                SessionKind::X11 => CapabilityStatus::unavailable("DISPLAY is not set"),
                SessionKind::Headless => {
                    CapabilityStatus::unavailable("no display server detected")
                }
            },
        }
    }
}

fn select_capture(probe: &HostProbe) -> CaptureChoice {
    if let Some(wl) = &probe.wayland
        && wl.wlr_screencopy
        && (wl.linux_dmabuf || wl.wl_shm)
    {
        return CaptureChoice::WlrScreencopy {
            dmabuf: wl.linux_dmabuf,
        };
    }
    if (probe.session.is_wayland() || matches!(probe.session, SessionKind::X11))
        && probe.portals.screencast
        && probe.tools.pipewire_lib
    {
        return CaptureChoice::PortalPipeWire;
    }
    CaptureChoice::None
}

fn select_outputs(probe: &HostProbe) -> OutputChoice {
    if probe.has_sway_socket && probe.tools.swaymsg {
        OutputChoice::Sway
    } else if probe.has_hyprland_sig && probe.tools.hyprctl {
        OutputChoice::Hyprland
    } else if matches!(select_capture(probe), CaptureChoice::PortalPipeWire) {
        OutputChoice::Portal
    } else if probe.wayland.is_some() {
        OutputChoice::WaylandReadOnly
    } else {
        OutputChoice::Null
    }
}

fn select_input(probe: &HostProbe) -> InputChoice {
    if let Some(wl) = &probe.wayland
        && wl.wlr_virtual_pointer
    {
        return InputChoice::WlrVirtualInput {
            keyboard: wl.virtual_keyboard,
        };
    }
    if (probe.session.is_wayland() || matches!(probe.session, SessionKind::X11))
        && probe.portals.remote_desktop
    {
        return InputChoice::PortalRemoteDesktop;
    }
    InputChoice::None
}

fn select_clipboard(probe: &HostProbe) -> ClipboardChoice {
    if let Some(wl) = &probe.wayland {
        if wl.wlr_data_control {
            return ClipboardChoice::AnchorWlClipboard {
                protocol: "wlr-data-control",
            };
        }
        if wl.ext_data_control {
            return ClipboardChoice::AnchorWlClipboard {
                protocol: "ext-data-control",
            };
        }
        if probe.has_x11_display {
            return ClipboardChoice::AnchorWlClipboard {
                protocol: "XWayland",
            };
        }
        return ClipboardChoice::None;
    }
    if matches!(probe.session, SessionKind::X11) && probe.has_x11_display {
        return ClipboardChoice::AnchorWlClipboard { protocol: "X11" };
    }
    ClipboardChoice::None
}

fn webcam_status(probe: &HostProbe) -> CapabilityStatus {
    if probe.tools.v4l2loopback_device {
        CapabilityStatus::available("v4l2loopback")
    } else if probe.tools.pipewire_lib {
        CapabilityStatus::available("PipeWire Video/Source")
    } else if probe.tools.pkexec {
        CapabilityStatus::needs_permission("v4l2loopback", "load kernel module via pkexec")
    } else {
        CapabilityStatus::unavailable("neither PipeWire nor v4l2loopback is available")
    }
}

/// Concrete platform plan resolved from a `HostProbe`.
pub struct PlatformPlan {
    pub selection: BackendSelection,
    pub capabilities: EnvironmentCapabilities,
    pub output_backend: Box<dyn OutputBackend>,
    pub capture_factory: Option<CaptureFactory>,
    pub input_factory: Option<InputFactory>,
    pub window_control: WindowControl,
}

impl PlatformPlan {
    pub fn from_probe(probe: &HostProbe) -> Self {
        let selection = BackendSelection::from_probe(probe);
        let capabilities = selection.capabilities(probe);

        let needs_portal = matches!(selection.capture, CaptureChoice::PortalPipeWire)
            || matches!(selection.input, InputChoice::PortalRemoteDesktop)
            || matches!(selection.outputs, OutputChoice::Portal);
        let portal_manager = needs_portal.then(|| {
            PortalSessionManager::new(
                matches!(selection.capture, CaptureChoice::PortalPipeWire)
                    || matches!(selection.outputs, OutputChoice::Portal),
                matches!(selection.input, InputChoice::PortalRemoteDesktop),
            )
        });

        let output_backend: Box<dyn OutputBackend> = match selection.outputs {
            OutputChoice::Sway => Box::new(SwayOutputBackend),
            OutputChoice::Hyprland => Box::new(HyprlandOutputBackend),
            OutputChoice::Portal => Box::new(PortalOutputBackend::new(
                portal_manager.clone().expect("portal manager"),
                probe.wayland.is_some(),
            )),
            OutputChoice::WaylandReadOnly => Box::new(WaylandReadOnlyOutputBackend),
            OutputChoice::Null => Box::new(NullOutputBackend),
        };

        let capture_factory: Option<CaptureFactory> = match selection.capture {
            CaptureChoice::WlrScreencopy { .. } => {
                Some(Arc::new(|| Box::new(WaylandScreencopyBackend::new())))
            }
            CaptureChoice::PortalPipeWire => {
                let mgr = portal_manager.clone().expect("portal manager");
                Some(Arc::new(move || {
                    Box::new(PortalCaptureBackend::new(mgr.clone()))
                }))
            }
            CaptureChoice::None => None,
        };

        let input_factory: Option<InputFactory> = match selection.input {
            InputChoice::WlrVirtualInput { .. } => Some(Arc::new(|| {
                WaylandInput::new().map(|w| Box::new(w) as Box<dyn InputBackend>)
            })),
            InputChoice::PortalRemoteDesktop => {
                let mgr = portal_manager.clone().expect("portal manager");
                Some(Arc::new(move || {
                    PortalRemoteDesktopInput::new(mgr.clone())
                        .map(|b| Box::new(b) as Box<dyn InputBackend>)
                }))
            }
            InputChoice::None => None,
        };

        let window_control = WindowControl {
            choice: selection.window_control,
        };

        Self {
            selection,
            capabilities,
            output_backend,
            capture_factory,
            input_factory,
            window_control,
        }
    }

    pub fn detect() -> Self {
        let probe = HostProbe::detect();
        Self::from_probe(&probe)
    }

    /// Build the `SessionHello` capability advertisements for this host based on
    /// what `PlatformPlan` actually supports.
    ///
    /// Core protocol/D-Bus capabilities (`device`, `files`, `notifications`,
    /// `sms`, `media`, `calls`, `commands`) are always advertised. Host-bound
    /// capabilities (`screen`, `input`, `camera`, `clipboard`) are advertised
    /// only when their probed backend is usable (`Available` or
    /// `NeedsPermission`).
    pub fn advertised_capabilities(&self) -> Vec<v2::CapabilityAdvertisement> {
        let mut caps = vec![device::advertisement()];
        if self.capabilities.screen_capture.is_usable() {
            caps.push(screen::advertisement());
        }
        if self.capabilities.pointer_input.is_usable()
            || self.capabilities.keyboard_input.is_usable()
        {
            caps.push(input::advertisement());
        }
        if self.capabilities.webcam_sink.is_usable() {
            caps.push(sdk_camera::advertisement());
        }
        if self.capabilities.clipboard.is_usable() {
            caps.push(clipboard::advertisement());
        }
        caps.extend([
            files::advertisement(),
            notifications::advertisement(),
            sms::advertisement(),
            media::advertisement(),
            calls::advertisement(),
            commands::advertisement(),
            ui::advertisement(),
        ]);
        caps
    }
}

/// Compositor-aware main window hide/show helper, isolating `swaymsg` from `main.rs`.
#[derive(Clone, Copy, Debug)]
pub struct WindowControl {
    choice: WindowControlChoice,
}

impl WindowControl {
    pub fn hide(&self, app_id: &str) {
        if self.choice == WindowControlChoice::SwayScratchpad {
            let _ = Command::new("swaymsg")
                .args([format!(r#"[app_id="{app_id}"] move scratchpad"#)])
                .spawn();
        }
    }

    pub fn show(&self, app_id: &str, was_hidden: bool) {
        if self.choice == WindowControlChoice::SwayScratchpad {
            let cmd = if was_hidden {
                format!(r#"[app_id="{app_id}"] scratchpad show; [app_id="{app_id}"] focus"#)
            } else {
                format!(r#"[app_id="{app_id}"] focus"#)
            };
            let _ = Command::new("swaymsg").arg(cmd).spawn();
        }
    }
}

/// Read-only Wayland output enumerator for non-Sway compositors (Hyprland,
/// labwc, river, Wayfire, GNOME, KDE). Lists real `wl_output`s and rejects
/// virtual output creation cleanly.
pub struct WaylandReadOnlyOutputBackend;

impl OutputBackend for WaylandReadOnlyOutputBackend {
    fn list_outputs(&self) -> Vec<OutputInfo> {
        query_wayland_outputs().unwrap_or_default()
    }

    fn create_virtual_output(
        &self,
        _width: u32,
        _height: u32,
        _refresh_mhz: Option<u32>,
    ) -> Result<OutputInfo, String> {
        Err("creating virtual displays is not supported on this compositor".into())
    }

    fn remove_virtual_output(&self, _id: &OutputId) -> Result<(), String> {
        Err("removing virtual displays is not supported on this compositor".into())
    }
}

/// Output backend for sessions without Wayland output enumeration (X11/headless).
pub struct NullOutputBackend;

impl OutputBackend for NullOutputBackend {
    fn list_outputs(&self) -> Vec<OutputInfo> {
        Vec::new()
    }

    fn create_virtual_output(
        &self,
        _width: u32,
        _height: u32,
        _refresh_mhz: Option<u32>,
    ) -> Result<OutputInfo, String> {
        Err("no Wayland display server available".into())
    }

    fn remove_virtual_output(&self, _id: &OutputId) -> Result<(), String> {
        Err("no Wayland display server available".into())
    }
}

// ---------------------------------------------------------------------------
// Low-level runtime probes
// ---------------------------------------------------------------------------

struct RegistryProbeState {
    globals: WaylandGlobals,
}

impl Dispatch<WlRegistry, ()> for RegistryProbeState {
    fn event(
        state: &mut Self,
        _registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            match interface.as_str() {
                "zwlr_screencopy_manager_v1" => state.globals.wlr_screencopy = true,
                "zwp_linux_dmabuf_v1" => state.globals.linux_dmabuf = true,
                "wl_shm" => state.globals.wl_shm = true,
                "zwlr_virtual_pointer_manager_v1" => state.globals.wlr_virtual_pointer = true,
                "zwp_virtual_keyboard_manager_v1" => state.globals.virtual_keyboard = true,
                "ext_data_control_manager_v1" => state.globals.ext_data_control = true,
                "zwlr_data_control_manager_v1" => state.globals.wlr_data_control = true,
                "wl_output" => state.globals.wl_outputs = state.globals.wl_outputs.saturating_add(1),
                _ => {}
            }
        }
    }
}

fn probe_wayland_globals() -> Option<WaylandGlobals> {
    let conn = Connection::connect_to_env().ok()?;
    let display = conn.display();
    let mut queue = conn.new_event_queue::<RegistryProbeState>();
    let qh = queue.handle();
    let _registry = display.get_registry(&qh, ());
    let mut state = RegistryProbeState {
        globals: WaylandGlobals::default(),
    };
    queue.roundtrip(&mut state).ok()?;
    Some(state.globals)
}

fn probe_xdg_portals() -> PortalGlobals {
    let Ok(conn) = zbus::blocking::Connection::session() else {
        return PortalGlobals::default();
    };
    let Ok(reply) = conn.call_method(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        Some("org.freedesktop.DBus.Introspectable"),
        "Introspect",
        &(),
    ) else {
        return PortalGlobals::default();
    };
    let Ok(xml) = reply.body().deserialize::<String>() else {
        return PortalGlobals::default();
    };
    parse_portal_introspection(&xml)
}

fn parse_portal_introspection(xml: &str) -> PortalGlobals {
    PortalGlobals {
        screencast: xml.contains("org.freedesktop.portal.ScreenCast"),
        remote_desktop: xml.contains("org.freedesktop.portal.RemoteDesktop"),
        clipboard: xml.contains("org.freedesktop.portal.Clipboard"),
    }
}

fn find_in_path(binary: &str) -> bool {
    let Some(paths) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&paths).any(|dir| {
        let candidate = dir.join(binary);
        is_executable_file(&candidate)
    })
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

#[derive(Default)]
struct OutputProbeState {
    outputs: Vec<ProbedWlOutput>,
}

struct ProbedWlOutput {
    global_name: u32,
    name: String,
    width: u32,
    height: u32,
    refresh_mhz: u32,
}

impl Dispatch<WlRegistry, ()> for OutputProbeState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == "wl_output"
        {
            registry.bind::<WlOutput, _, _>(name, version.min(4), qh, name);
            state.outputs.push(ProbedWlOutput {
                global_name: name,
                name: String::new(),
                width: 0,
                height: 0,
                refresh_mhz: 60_000,
            });
        }
    }
}

impl Dispatch<WlOutput, u32> for OutputProbeState {
    fn event(
        state: &mut Self,
        _proxy: &WlOutput,
        event: wl_output::Event,
        global_name: &u32,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(entry) = state
            .outputs
            .iter_mut()
            .find(|o| o.global_name == *global_name)
        else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => entry.name = name,
            wl_output::Event::Mode {
                flags,
                width,
                height,
                refresh,
            } => {
                let is_current = flags
                    .into_result()
                    .is_ok_and(|f| f.contains(wl_output::Mode::Current));
                if is_current || entry.width == 0 {
                    entry.width = width.max(0) as u32;
                    entry.height = height.max(0) as u32;
                    if refresh > 0 {
                        entry.refresh_mhz = refresh as u32;
                    }
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn enumerate_wayland_outputs() -> Result<Vec<OutputInfo>, String> {
    query_wayland_outputs()
}

fn query_wayland_outputs() -> Result<Vec<OutputInfo>, String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("wayland connect: {e}"))?;
    let display = conn.display();
    let mut queue = conn.new_event_queue::<OutputProbeState>();
    let qh = queue.handle();
    let _registry = display.get_registry(&qh, ());
    let mut state = OutputProbeState::default();
    // First roundtrip binds wl_output globals; second receives their Name/Mode events.
    queue
        .roundtrip(&mut state)
        .map_err(|e| format!("wayland registry roundtrip: {e}"))?;
    queue
        .roundtrip(&mut state)
        .map_err(|e| format!("wayland output roundtrip: {e}"))?;

    Ok(state
        .outputs
        .into_iter()
        .enumerate()
        .filter(|(_, o)| o.width > 0 && o.height > 0)
        .map(|(idx, o)| {
            let name = if o.name.is_empty() {
                format!("WL-OUTPUT-{idx}")
            } else {
                o.name
            };
            OutputInfo {
                id: OutputId(name.clone()),
                name,
                width: o.width,
                height: o.height,
                refresh_mhz: o.refresh_mhz,
                is_virtual: false,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sway_probe() -> HostProbe {
        HostProbe {
            session: SessionKind::Wayland {
                compositor: "sway".into(),
            },
            has_sway_socket: true,
            has_hyprland_sig: false,
            has_x11_display: true,
            wayland: Some(WaylandGlobals {
                wlr_screencopy: true,
                linux_dmabuf: true,
                wl_shm: true,
                wlr_virtual_pointer: true,
                virtual_keyboard: true,
                ext_data_control: false,
                wlr_data_control: true,
                wl_outputs: 1,
            }),
            portals: PortalGlobals {
                screencast: true,
                remote_desktop: false,
                clipboard: false,
            },
            tools: ToolPresence {
                swaymsg: true,
                hyprctl: false,
                v4l2loopback_device: true,
                pkexec: true,
                pipewire_lib: true,
            },
        }
    }

    fn hyprland_probe() -> HostProbe {
        HostProbe {
            session: SessionKind::Wayland {
                compositor: "Hyprland".into(),
            },
            has_sway_socket: false,
            has_hyprland_sig: true,
            has_x11_display: true,
            wayland: Some(WaylandGlobals {
                wlr_screencopy: true,
                linux_dmabuf: true,
                wl_shm: true,
                wlr_virtual_pointer: true,
                virtual_keyboard: true,
                ext_data_control: true,
                wlr_data_control: true,
                wl_outputs: 2,
            }),
            portals: PortalGlobals {
                screencast: true,
                remote_desktop: false,
                clipboard: false,
            },
            tools: ToolPresence {
                swaymsg: false,
                hyprctl: true,
                v4l2loopback_device: false,
                pkexec: true,
                pipewire_lib: true,
            },
        }
    }

    fn gnome_probe() -> HostProbe {
        HostProbe {
            session: SessionKind::Wayland {
                compositor: "GNOME".into(),
            },
            has_sway_socket: false,
            has_hyprland_sig: false,
            has_x11_display: true,
            wayland: Some(WaylandGlobals {
                wlr_screencopy: false,
                linux_dmabuf: true,
                wl_shm: true,
                wlr_virtual_pointer: false,
                virtual_keyboard: false,
                ext_data_control: false,
                wlr_data_control: false,
                wl_outputs: 1,
            }),
            portals: PortalGlobals {
                screencast: true,
                remote_desktop: true,
                clipboard: true,
            },
            tools: ToolPresence {
                swaymsg: false,
                hyprctl: false,
                v4l2loopback_device: false,
                pkexec: true,
                pipewire_lib: true,
            },
        }
    }

    fn kde_probe() -> HostProbe {
        HostProbe {
            session: SessionKind::Wayland {
                compositor: "KDE".into(),
            },
            has_sway_socket: false,
            has_hyprland_sig: false,
            has_x11_display: true,
            wayland: Some(WaylandGlobals {
                wlr_screencopy: false,
                linux_dmabuf: true,
                wl_shm: true,
                wlr_virtual_pointer: false,
                virtual_keyboard: false,
                ext_data_control: true,
                wlr_data_control: false,
                wl_outputs: 2,
            }),
            portals: PortalGlobals {
                screencast: true,
                remote_desktop: true,
                clipboard: false,
            },
            tools: ToolPresence {
                swaymsg: false,
                hyprctl: false,
                v4l2loopback_device: false,
                pkexec: false,
                pipewire_lib: true,
            },
        }
    }

    #[test]
    fn sway_selects_full_wlroots_fast_path() {
        let probe = sway_probe();
        let plan = PlatformPlan::from_probe(&probe);

        assert_eq!(
            plan.selection.capture,
            CaptureChoice::WlrScreencopy { dmabuf: true }
        );
        assert_eq!(plan.selection.outputs, OutputChoice::Sway);
        assert_eq!(
            plan.selection.input,
            InputChoice::WlrVirtualInput { keyboard: true }
        );
        assert_eq!(
            plan.selection.clipboard,
            ClipboardChoice::AnchorWlClipboard {
                protocol: "wlr-data-control"
            }
        );
        assert_eq!(
            plan.selection.window_control,
            WindowControlChoice::SwayScratchpad
        );
        assert!(plan.capture_factory.is_some());
        assert!(plan.input_factory.is_some());

        assert!(plan.capabilities.screen_capture.is_available());
        assert!(plan.capabilities.virtual_displays.is_available());
        assert!(plan.capabilities.pointer_input.is_available());
        assert!(plan.capabilities.keyboard_input.is_available());
        assert!(plan.capabilities.clipboard.is_available());
        assert!(plan.capabilities.webcam_sink.is_available());
    }

    #[test]
    fn hyprland_selects_wlroots_capture_and_hyprctl_virtual_outputs() {
        let probe = hyprland_probe();
        let plan = PlatformPlan::from_probe(&probe);

        assert_eq!(
            plan.selection.capture,
            CaptureChoice::WlrScreencopy { dmabuf: true }
        );
        assert_eq!(plan.selection.outputs, OutputChoice::Hyprland);
        assert_eq!(
            plan.selection.input,
            InputChoice::WlrVirtualInput { keyboard: true }
        );
        assert_eq!(
            plan.selection.clipboard,
            ClipboardChoice::AnchorWlClipboard {
                protocol: "wlr-data-control"
            }
        );
        assert_eq!(plan.selection.window_control, WindowControlChoice::Generic);

        assert!(plan.capabilities.screen_capture.is_available());
        assert!(plan.capabilities.virtual_displays.is_available());
        assert!(plan.capabilities.webcam_sink.is_available());
    }

    #[test]
    fn gnome_selects_portal_pipewire_capture_virtual_outputs_and_remote_desktop_input() {
        let probe = gnome_probe();
        let plan = PlatformPlan::from_probe(&probe);

        assert_eq!(plan.selection.capture, CaptureChoice::PortalPipeWire);
        assert_eq!(plan.selection.outputs, OutputChoice::Portal);
        assert_eq!(plan.selection.input, InputChoice::PortalRemoteDesktop);
        assert_eq!(
            plan.selection.clipboard,
            ClipboardChoice::AnchorWlClipboard {
                protocol: "XWayland"
            }
        );
        assert!(plan.capture_factory.is_some());
        assert!(plan.input_factory.is_some());

        assert!(plan.capabilities.screen_capture.is_usable());
        assert!(plan.capabilities.virtual_displays.is_usable());
        assert!(plan.capabilities.pointer_input.is_usable());
        assert!(plan.capabilities.keyboard_input.is_usable());
        assert!(plan.capabilities.clipboard.is_available());
    }

    #[test]
    fn kde_selects_portal_backends_and_ext_data_control_clipboard() {
        let probe = kde_probe();
        let plan = PlatformPlan::from_probe(&probe);

        assert_eq!(plan.selection.capture, CaptureChoice::PortalPipeWire);
        assert_eq!(plan.selection.outputs, OutputChoice::Portal);
        assert_eq!(plan.selection.input, InputChoice::PortalRemoteDesktop);
        assert_eq!(
            plan.selection.clipboard,
            ClipboardChoice::AnchorWlClipboard {
                protocol: "ext-data-control"
            }
        );
        assert!(plan.capture_factory.is_some());
        assert!(plan.input_factory.is_some());
        assert!(plan.capabilities.screen_capture.is_usable());
        assert!(plan.capabilities.virtual_displays.is_usable());
        assert!(plan.capabilities.pointer_input.is_usable());
        assert!(plan.capabilities.keyboard_input.is_usable());
        assert!(plan.capabilities.clipboard.is_available());
        assert!(plan.capabilities.webcam_sink.is_available());
    }

    #[test]
    fn wlroots_without_dmabuf_falls_back_to_wl_shm_capture() {
        let mut probe = sway_probe();
        probe.wayland.as_mut().unwrap().linux_dmabuf = false;
        probe.portals.screencast = false;

        let plan = PlatformPlan::from_probe(&probe);
        assert_eq!(
            plan.selection.capture,
            CaptureChoice::WlrScreencopy { dmabuf: false }
        );
        assert!(plan.capture_factory.is_some());
        assert!(plan.capabilities.screen_capture.is_available());
        assert!(
            plan.capabilities
                .screen_capture
                .summary()
                .contains("wl_shm")
        );
    }

    #[test]
    fn portal_without_libpipewire_reports_missing_runtime_library() {
        let mut probe = gnome_probe();
        probe.tools.pipewire_lib = false;

        let plan = PlatformPlan::from_probe(&probe);
        assert_eq!(plan.selection.capture, CaptureChoice::None);
        assert!(plan.capture_factory.is_none());
        assert!(!plan.capabilities.screen_capture.is_usable());
        assert!(
            plan.capabilities
                .screen_capture
                .detail()
                .unwrap()
                .contains("libpipewire-0.3.so.0")
        );
    }

    #[test]
    fn pointer_only_compositor_reports_keyboard_unavailable() {
        let mut probe = sway_probe();
        probe.wayland.as_mut().unwrap().virtual_keyboard = false;

        let plan = PlatformPlan::from_probe(&probe);
        assert_eq!(
            plan.selection.input,
            InputChoice::WlrVirtualInput { keyboard: false }
        );
        assert!(plan.input_factory.is_some());
        assert!(plan.capabilities.pointer_input.is_available());
        assert!(!plan.capabilities.keyboard_input.is_usable());
    }

    #[test]
    fn x11_and_headless_degrade_cleanly_to_null_backends() {
        let x11_probe = HostProbe {
            session: SessionKind::X11,
            has_x11_display: true,
            ..HostProbe::default()
        };
        let x11_plan = PlatformPlan::from_probe(&x11_probe);
        assert_eq!(x11_plan.selection.capture, CaptureChoice::None);
        assert_eq!(x11_plan.selection.outputs, OutputChoice::Null);
        assert_eq!(x11_plan.selection.input, InputChoice::None);
        assert_eq!(
            x11_plan.selection.clipboard,
            ClipboardChoice::AnchorWlClipboard { protocol: "X11" }
        );
        assert!(x11_plan.capabilities.clipboard.is_available());

        let headless_probe = HostProbe {
            session: SessionKind::Headless,
            has_x11_display: false,
            ..HostProbe::default()
        };
        let headless_plan = PlatformPlan::from_probe(&headless_probe);
        assert_eq!(headless_plan.selection.capture, CaptureChoice::None);
        assert_eq!(headless_plan.selection.outputs, OutputChoice::Null);
        assert_eq!(headless_plan.selection.input, InputChoice::None);
        assert_eq!(headless_plan.selection.clipboard, ClipboardChoice::None);
        assert_eq!(
            headless_plan.selection.window_control,
            WindowControlChoice::Generic
        );
        assert!(headless_plan.capture_factory.is_none());
        assert!(headless_plan.input_factory.is_none());
        assert!(headless_plan.output_backend.list_outputs().is_empty());
        assert!(!headless_plan.capabilities.screen_capture.is_usable());
        assert!(!headless_plan.capabilities.pointer_input.is_usable());
        assert!(!headless_plan.capabilities.clipboard.is_usable());
    }

    #[test]
    fn portal_introspection_parser_detects_screencast_remote_desktop_and_clipboard() {
        let gnome_xml = r#"
            <node>
              <interface name="org.freedesktop.portal.ScreenCast"/>
              <interface name="org.freedesktop.portal.RemoteDesktop"/>
              <interface name="org.freedesktop.portal.Clipboard"/>
            </node>
        "#;
        assert_eq!(
            parse_portal_introspection(gnome_xml),
            PortalGlobals {
                screencast: true,
                remote_desktop: true,
                clipboard: true,
            }
        );

        let minimal_xml = r#"<node><interface name="org.freedesktop.portal.Settings"/></node>"#;
        assert_eq!(
            parse_portal_introspection(minimal_xml),
            PortalGlobals::default()
        );
    }

    #[test]
    fn advertised_capabilities_follow_platform_plan() {
        let names = |plan: &PlatformPlan| -> Vec<String> {
            plan.advertised_capabilities()
                .into_iter()
                .map(|c| c.name)
                .collect()
        };

        // Full wlroots / Sway host advertises all 12 capabilities (11 built-in + org.anchor.ui).
        let sway_caps = names(&PlatformPlan::from_probe(&sway_probe()));
        assert_eq!(sway_caps.len(), 12);
        assert!(sway_caps.contains(&"org.anchor.screen".to_string()));
        assert!(sway_caps.contains(&"org.anchor.input".to_string()));
        assert!(sway_caps.contains(&"org.anchor.camera".to_string()));
        assert!(sway_caps.contains(&"org.anchor.clipboard".to_string()));
        assert!(sway_caps.contains(&"org.anchor.ui".to_string()));

        // Pure GNOME Wayland with portals + PipeWire (no data-control protocol
        // and no XWayland DISPLAY): advertises screen, input, camera, omits clipboard.
        let mut gnome = kde_probe();
        gnome.session = SessionKind::Wayland {
            compositor: "GNOME".into(),
        };
        gnome.has_x11_display = false;
        if let Some(wl) = gnome.wayland.as_mut() {
            wl.ext_data_control = false;
            wl.wlr_data_control = false;
        }
        let gnome_caps = names(&PlatformPlan::from_probe(&gnome));
        assert!(gnome_caps.contains(&"org.anchor.screen".to_string()));
        assert!(gnome_caps.contains(&"org.anchor.input".to_string()));
        assert!(gnome_caps.contains(&"org.anchor.camera".to_string()));
        assert!(!gnome_caps.contains(&"org.anchor.clipboard".to_string()));
        assert_eq!(gnome_caps.len(), 11);

        // Headless host without display server or webcam sink:
        // omits screen, input, camera, clipboard; keeps the 8 core capabilities.
        let headless = HostProbe {
            session: SessionKind::Headless,
            has_sway_socket: false,
            has_hyprland_sig: false,
            has_x11_display: false,
            wayland: None,
            portals: PortalGlobals::default(),
            tools: ToolPresence::default(),
        };
        let headless_caps = names(&PlatformPlan::from_probe(&headless));
        assert_eq!(headless_caps.len(), 8);
        assert!(!headless_caps.contains(&"org.anchor.screen".to_string()));
        assert!(!headless_caps.contains(&"org.anchor.input".to_string()));
        assert!(!headless_caps.contains(&"org.anchor.camera".to_string()));
        assert!(!headless_caps.contains(&"org.anchor.clipboard".to_string()));
        assert!(headless_caps.contains(&"org.anchor.device".to_string()));
        assert!(headless_caps.contains(&"org.anchor.files".to_string()));
        assert!(headless_caps.contains(&"org.anchor.notifications".to_string()));
        assert!(headless_caps.contains(&"org.anchor.commands".to_string()));
    }

    #[test]
    fn live_host_probe_never_panics_and_produces_consistent_plan() {
        let probe = HostProbe::detect();
        let plan = PlatformPlan::from_probe(&probe);
        assert_eq!(
            plan.capture_factory.is_some(),
            plan.capabilities.screen_capture.is_usable()
        );
        assert_eq!(
            plan.input_factory.is_some(),
            plan.capabilities.pointer_input.is_usable()
        );
        if probe.wayland.is_some() {
            assert!(probe.session.is_wayland());
        }
    }
}
