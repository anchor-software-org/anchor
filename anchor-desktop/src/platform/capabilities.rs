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
    audio as sdk_audio, calls, camera as sdk_camera, clipboard, commands, device, files, input,
    media, notifications, screen, sms, ui, v2,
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
        gamescope::{GamescopeCapture, GamescopeInput, GamescopeOutputBackend},
        hyprland::HyprlandOutputBackend,
        portal::{
            PortalCaptureBackend, PortalOutputBackend, PortalRemoteDesktopInput,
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
    /// SteamOS Game Mode.
    pub gamescope: bool,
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

        let gamescope = desktop_name == "gamescope";
        let session = if gamescope
            || wayland.is_some()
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
            pipewire_lib: anchor_pipewire::is_available(),
        };

        Self {
            session,
            gamescope,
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
    /// Gamescope's own PipeWire source (SteamOS Game Mode).
    Gamescope,
    None,
}

/// Chosen output enumeration / virtual display strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputChoice {
    Sway,
    Hyprland,
    /// XDG Desktop Portal ScreenCast outputs + virtual monitors (GNOME / KDE).
    Portal,
    Gamescope,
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
    /// Gamescope's libei socket (SteamOS Game Mode).
    Gamescope,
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
    Sway,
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
            WindowControlChoice::Sway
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
            audio_bridge: audio_status(probe),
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
            CaptureChoice::Gamescope => CapabilityStatus::available("Gamescope PipeWire"),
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
            OutputChoice::Gamescope => CapabilityStatus::unavailable("Game Mode has no virtual displays"),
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
            InputChoice::Gamescope => CapabilityStatus::available("Gamescope libei"),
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
            InputChoice::Gamescope => CapabilityStatus::available("Gamescope libei"),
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
    if probe.gamescope {
        return if probe.tools.pipewire_lib {
            CaptureChoice::Gamescope
        } else {
            CaptureChoice::None
        };
    }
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
    if probe.gamescope {
        OutputChoice::Gamescope
    } else if probe.has_sway_socket && probe.tools.swaymsg {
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
    if probe.gamescope {
        return InputChoice::Gamescope;
    }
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
    if probe.gamescope && probe.has_x11_display {
        return ClipboardChoice::AnchorWlClipboard { protocol: "XWayland" };
    }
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

fn audio_status(probe: &HostProbe) -> CapabilityStatus {
    if probe.tools.pipewire_lib {
        CapabilityStatus::available("PipeWire Audio")
    } else {
        CapabilityStatus::unavailable("libpipewire-0.3.so.0 not found")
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
            OutputChoice::Gamescope => Box::new(GamescopeOutputBackend),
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
            CaptureChoice::Gamescope => Some(Arc::new(|| Box::new(GamescopeCapture::default()))),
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
            InputChoice::Gamescope => Some(Arc::new(|| {
                GamescopeInput::new().map(|b| Box::new(b) as Box<dyn InputBackend>)
            })),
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
        if self.capabilities.audio_bridge.is_usable() {
            caps.push(sdk_audio::advertisement());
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

/// Compositor-aware main window focus helper, isolating `swaymsg` from `main.rs`.
#[derive(Clone, Copy, Debug)]
pub struct WindowControl {
    choice: WindowControlChoice,
}

impl WindowControl {
    pub fn focus(&self, app_id: &str) {
        if self.choice == WindowControlChoice::Sway {
            let _ = Command::new("swaymsg")
                .arg(format!(r#"[app_id="{app_id}"] focus"#))
                .spawn();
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

    fn wl_probe(compositor: &str, wayland: WaylandGlobals, portals: PortalGlobals) -> HostProbe {
        HostProbe {
            session: SessionKind::Wayland {
                compositor: compositor.into(),
            },
            has_x11_display: true,
            wayland: Some(wayland),
            portals,
            tools: ToolPresence {
                pipewire_lib: true,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn sway_probe() -> HostProbe {
        let mut p = wl_probe(
            "sway",
            WaylandGlobals {
                wlr_screencopy: true,
                linux_dmabuf: true,
                wl_shm: true,
                wlr_virtual_pointer: true,
                virtual_keyboard: true,
                wlr_data_control: true,
                wl_outputs: 1,
                ..Default::default()
            },
            PortalGlobals {
                screencast: true,
                ..Default::default()
            },
        );
        p.has_sway_socket = true;
        p.tools.swaymsg = true;
        p.tools.v4l2loopback_device = true;
        p
    }

    fn portal_probe(compositor: &str, ext_data_control: bool) -> HostProbe {
        wl_probe(
            compositor,
            WaylandGlobals {
                linux_dmabuf: true,
                wl_shm: true,
                ext_data_control,
                wl_outputs: 1,
                ..Default::default()
            },
            PortalGlobals {
                screencast: true,
                remote_desktop: true,
                clipboard: !ext_data_control,
            },
        )
    }

    #[test]
    fn compositor_matrix_selects_expected_backends() {
        let sway = PlatformPlan::from_probe(&sway_probe());
        assert_eq!(sway.selection.capture, CaptureChoice::WlrScreencopy { dmabuf: true });
        assert_eq!(sway.selection.outputs, OutputChoice::Sway);
        assert_eq!(sway.selection.input, InputChoice::WlrVirtualInput { keyboard: true });
        assert_eq!(sway.selection.clipboard, ClipboardChoice::AnchorWlClipboard { protocol: "wlr-data-control" });
        assert_eq!(sway.selection.window_control, WindowControlChoice::Sway);
        assert!(sway.capture_factory.is_some() && sway.input_factory.is_some());

        let mut hypr = sway_probe();
        hypr.session = SessionKind::Wayland { compositor: "Hyprland".into() };
        hypr.has_sway_socket = false;
        hypr.has_hyprland_sig = true;
        hypr.tools.swaymsg = false;
        hypr.tools.hyprctl = true;
        let hypr_plan = PlatformPlan::from_probe(&hypr);
        assert_eq!(hypr_plan.selection.outputs, OutputChoice::Hyprland);
        assert_eq!(hypr_plan.selection.window_control, WindowControlChoice::Generic);

        let gnome = PlatformPlan::from_probe(&portal_probe("GNOME", false));
        assert_eq!(gnome.selection.capture, CaptureChoice::PortalPipeWire);
        assert_eq!(gnome.selection.outputs, OutputChoice::Portal);
        assert_eq!(gnome.selection.input, InputChoice::PortalRemoteDesktop);
        assert_eq!(gnome.selection.clipboard, ClipboardChoice::AnchorWlClipboard { protocol: "XWayland" });

        let kde = PlatformPlan::from_probe(&portal_probe("KDE", true));
        assert_eq!(kde.selection.capture, CaptureChoice::PortalPipeWire);
        assert_eq!(kde.selection.clipboard, ClipboardChoice::AnchorWlClipboard { protocol: "ext-data-control" });
        assert!(kde.capabilities.webcam_sink.is_available());
    }

    #[test]
    fn game_mode_never_asks_for_permission() {
        // Game Mode has desktop portals too, but nothing there can show their prompts.
        let mut probe = portal_probe("gamescope", false);
        probe.wayland = None;
        probe.gamescope = true;
        let plan = PlatformPlan::from_probe(&probe);
        assert_eq!(plan.selection.capture, CaptureChoice::Gamescope);
        assert_eq!(plan.selection.outputs, OutputChoice::Gamescope);
        assert_eq!(plan.selection.input, InputChoice::Gamescope);
        assert!(plan.capabilities.screen_capture.is_available());
        assert!(plan.capabilities.pointer_input.is_available() && plan.capabilities.keyboard_input.is_available());
        assert!(plan.capabilities.clipboard.is_available());

        probe.tools.pipewire_lib = false;
        assert!(PlatformPlan::from_probe(&probe).capture_factory.is_none());
    }

    #[test]
    fn fallbacks_and_degraded_sessions() {
        let mut shm = sway_probe();
        shm.wayland.as_mut().unwrap().linux_dmabuf = false;
        shm.portals.screencast = false;
        let shm_plan = PlatformPlan::from_probe(&shm);
        assert_eq!(shm_plan.selection.capture, CaptureChoice::WlrScreencopy { dmabuf: false });
        assert!(shm_plan.capabilities.screen_capture.summary().contains("wl_shm"));

        let mut no_pw = portal_probe("GNOME", false);
        no_pw.tools.pipewire_lib = false;
        let no_pw_plan = PlatformPlan::from_probe(&no_pw);
        assert_eq!(no_pw_plan.selection.capture, CaptureChoice::None);
        assert!(no_pw_plan.capabilities.screen_capture.detail().unwrap().contains("libpipewire-0.3.so.0"));

        let mut ptr_only = sway_probe();
        ptr_only.wayland.as_mut().unwrap().virtual_keyboard = false;
        let ptr_plan = PlatformPlan::from_probe(&ptr_only);
        assert_eq!(ptr_plan.selection.input, InputChoice::WlrVirtualInput { keyboard: false });
        assert!(ptr_plan.capabilities.pointer_input.is_available());
        assert!(!ptr_plan.capabilities.keyboard_input.is_usable());

        let x11 = PlatformPlan::from_probe(&HostProbe {
            session: SessionKind::X11,
            has_x11_display: true,
            ..Default::default()
        });
        assert_eq!(x11.selection.capture, CaptureChoice::None);
        assert_eq!(x11.selection.clipboard, ClipboardChoice::AnchorWlClipboard { protocol: "X11" });

        let headless = PlatformPlan::from_probe(&HostProbe::default());
        assert_eq!(headless.selection.capture, CaptureChoice::None);
        assert_eq!(headless.selection.clipboard, ClipboardChoice::None);
        assert!(headless.capture_factory.is_none() && headless.input_factory.is_none());
    }

    #[test]
    fn portal_introspection_and_capability_advertisement() {
        let xml = r#"<node><interface name="org.freedesktop.portal.ScreenCast"/><interface name="org.freedesktop.portal.RemoteDesktop"/><interface name="org.freedesktop.portal.Clipboard"/></node>"#;
        assert_eq!(
            parse_portal_introspection(xml),
            PortalGlobals { screencast: true, remote_desktop: true, clipboard: true }
        );
        assert_eq!(
            parse_portal_introspection(r#"<node><interface name="org.freedesktop.portal.Settings"/></node>"#),
            PortalGlobals::default()
        );

        let caps = |p: &HostProbe| -> Vec<String> {
            PlatformPlan::from_probe(p)
                .advertised_capabilities()
                .into_iter()
                .map(|c| c.name)
                .collect()
        };

        let sway_caps = caps(&sway_probe());
        assert_eq!(sway_caps.len(), 13);
        assert!(sway_caps.iter().any(|c| c == "org.anchor.audio"));

        let mut pure_gnome = portal_probe("GNOME", false);
        pure_gnome.has_x11_display = false;
        let gnome_caps = caps(&pure_gnome);
        assert_eq!(gnome_caps.len(), 12);
        assert!(gnome_caps.iter().any(|c| c == "org.anchor.audio"));
        assert!(!gnome_caps.iter().any(|c| c == "org.anchor.clipboard"));

        let headless_caps = caps(&HostProbe::default());
        assert_eq!(headless_caps.len(), 8);
        for omitted in [
            "org.anchor.screen",
            "org.anchor.input",
            "org.anchor.camera",
            "org.anchor.audio",
            "org.anchor.clipboard",
        ] {
            assert!(!headless_caps.iter().any(|c| c == omitted));
        }
    }

    #[test]
    fn live_host_probe_is_consistent() {
        let probe = HostProbe::detect();
        let plan = PlatformPlan::from_probe(&probe);
        assert_eq!(plan.capture_factory.is_some(), plan.capabilities.screen_capture.is_usable());
        assert_eq!(plan.input_factory.is_some(), plan.capabilities.pointer_input.is_usable());
    }
}
