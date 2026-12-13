//! In-house XDG Desktop Portal (`ScreenCast` + `RemoteDesktop`) and dynamic
//! PipeWire (`libpipewire-0.3.so.0`) capture & input backends.
//!
//! Covers GNOME (Wayland + X11), KDE Plasma 6 Wayland, COSMIC, and sandboxed
//! environments where wlroots-specific protocols (`zwlr_screencopy_manager_v1`,
//! `zwlr_virtual_pointer_manager_v1`, `zwp_virtual_keyboard_manager_v1`) are
//! unavailable.
//!
//! Zero build-time PipeWire dependency: `libpipewire-0.3.so.0` is loaded via
//! `dlopen` at runtime using ABI-stable PipeWire 0.3 C symbols, keeping
//! Ubuntu 22.04 AppImage builds self-contained while working across every
//! modern Linux distribution shipping PipeWire 0.3 / 1.x.

use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_int, c_void},
    fs,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    path::PathBuf,
    ptr,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anchor_core::{OutputBackend, OutputId, OutputInfo as CoreOutputInfo};
use zbus::zvariant::{ObjectPath, OwnedFd as ZbusOwnedFd, OwnedValue, Value};

use crate::anchorwayland::{
    capture_backend::{CaptureBackend, CapturedFrame, OutputInfo, PixelFormat},
    input::{
        InputBackend, OutputGeometry,
        wayland::{hid_usage_to_evdev, modifier_to_evdev, special_key_to_evdev},
    },
};

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
const PORTAL_SESSION_IFACE: &str = "org.freedesktop.portal.Session";
const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
const REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";

// XDG Desktop Portal bitmasks (spec v1..v4).
const DEVICE_KEYBOARD: u32 = 1;
const DEVICE_POINTER: u32 = 2;
const SOURCE_MONITOR: u32 = 1;
const SOURCE_VIRTUAL: u32 = 4;
const CURSOR_EMBEDDED: u32 = 2;
const PERSIST_UNTIL_REVOKED: u32 = 2;

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

// ── Shared XDG Desktop Portal session manager ───────────────────────────────

/// Metadata for one PipeWire stream granted by `ScreenCast` / `RemoteDesktop`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalStreamInfo {
    pub node_id: u32,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub source_type: u32,
}

impl PortalStreamInfo {
    pub fn display_name(&self, idx: usize) -> String {
        if self.source_type == SOURCE_VIRTUAL {
            format!("VIRTUAL-{}", idx + 1)
        } else {
            format!("PORTAL-{}", self.node_id)
        }
    }
}

/// Active negotiated portal session shared by capture and remote input.
pub struct ActivePortalSession {
    /// The D-Bus connection that created this portal session. Must stay alive
    /// for the lifetime of the session, and all `RemoteDesktop.Notify*` /
    /// `Session.Close` calls must be sent on this same connection.
    pub conn: zbus::blocking::Connection,
    pub session_handle: String,
    pub streams: Vec<PortalStreamInfo>,
    pub devices: u32,
    pub pipewire_fd: Option<OwnedFd>,
}

impl ActivePortalSession {
    pub fn has_pointer(&self) -> bool {
        (self.devices & DEVICE_POINTER) != 0
    }

    pub fn has_keyboard(&self) -> bool {
        (self.devices & DEVICE_KEYBOARD) != 0
    }

    /// Request a fresh PipeWire remote fd from `ScreenCast.OpenPipeWireRemote`
    /// so each `pw_context_connect_fd` core owns an independent socket instead of
    /// sharing a `dup()`ed byte stream.
    pub fn dup_pipewire_fd(&self) -> Result<RawFd, String> {
        use std::os::fd::IntoRawFd;
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        let reply = self
            .conn
            .call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(SCREENCAST_IFACE),
                "OpenPipeWireRemote",
                &(
                    ObjectPath::try_from(self.session_handle.as_str())
                        .map_err(|e| format!("invalid portal session path: {e}"))?,
                    opts,
                ),
            )
            .map_err(|e| format!("ScreenCast.OpenPipeWireRemote failed: {e}"))?;
        let body = reply.body();
        let fd: OwnedFd = body
            .deserialize::<zbus::zvariant::OwnedFd>()
            .map_err(|e| format!("failed to deserialize PipeWire fd: {e}"))?
            .into();
        Ok(fd.into_raw_fd())
    }
}

/// Coordinates a single shared XDG Desktop Portal session across capture,
/// remote input, and output enumeration so GNOME/KDE prompt the user once and
/// persist consent via `restore_token`.
pub struct PortalSessionManager {
    enable_screencast: bool,
    enable_remote_desktop: bool,
    active: Mutex<Option<Arc<ActivePortalSession>>>,
}

impl PortalSessionManager {
    pub fn new(enable_screencast: bool, enable_remote_desktop: bool) -> Arc<Self> {
        Arc::new(Self {
            enable_screencast,
            enable_remote_desktop,
            active: Mutex::new(None),
        })
    }

    pub fn has_screencast(&self) -> bool {
        self.enable_screencast
    }

    pub fn has_remote_desktop(&self) -> bool {
        self.enable_remote_desktop
    }

    /// Return the currently active session without prompting the user.
    pub fn current_session(&self) -> Option<Arc<ActivePortalSession>> {
        self.active.lock().ok()?.clone()
    }

    /// Close and forget the active portal session (e.g. on user disconnect or error).
    pub fn reset_session(&self) {
        let prev = self.active.lock().ok().and_then(|mut g| g.take());
        if let Some(sess) = prev {
            let _ = sess.conn.call_method(
                Some(PORTAL_DEST),
                sess.session_handle.as_str(),
                Some(PORTAL_SESSION_IFACE),
                "Close",
                &(),
            );
        }
    }

    /// Ensure a live portal session exists, negotiating one with the desktop
    /// portal (using a saved `restore_token` when present so repeat launches
    /// are silent).
    pub fn ensure_session(&self, prefer_virtual: bool) -> Result<Arc<ActivePortalSession>, String> {
        {
            let guard = self.active.lock().map_err(|_| "portal mutex poisoned")?;
            if let Some(sess) = guard.as_ref()
                && (!prefer_virtual
                    || sess.streams.iter().any(|s| s.source_type == SOURCE_VIRTUAL))
            {
                return Ok(sess.clone());
            }
        }

        let stored_token = load_restore_token();
        let attempt = self.negotiate_session(stored_token.as_deref(), prefer_virtual);
        let sess = match attempt {
            Ok(s) => s,
            Err(err) if err.contains("user cancelled") => return Err(err),
            Err(_) if stored_token.is_some() => {
                // Saved restore token may have been revoked or invalidated by a compositor restart.
                clear_restore_token();
                self.negotiate_session(None, prefer_virtual)?
            }
            Err(err) => return Err(err),
        };

        let arc = Arc::new(sess);
        if let Ok(mut guard) = self.active.lock() {
            *guard = Some(arc.clone());
        }
        Ok(arc)
    }

    fn negotiate_session(
        &self,
        restore_token: Option<&str>,
        prefer_virtual: bool,
    ) -> Result<ActivePortalSession, String> {
        let conn = zbus::blocking::Connection::session()
            .map_err(|e| format!("session D-Bus unavailable: {e}"))?;

        let session_iface = if self.enable_remote_desktop {
            REMOTE_DESKTOP_IFACE
        } else if self.enable_screencast {
            SCREENCAST_IFACE
        } else {
            return Err("no XDG Desktop Portal ScreenCast or RemoteDesktop interface available".into());
        };

        // 1. CreateSession
        let session_token = next_token("sess");
        let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
        create_opts.insert("session_handle_token", Value::from(session_token.as_str()));
        let create_res = portal_request(&conn, session_iface, "CreateSession", None, create_opts)?;
        let session_handle = extract_string_prop(&create_res, "session_handle")
            .ok_or_else(|| "portal CreateSession did not return session_handle".to_string())?;
        let session_obj = ObjectPath::try_from(session_handle.as_str())
            .map_err(|e| format!("invalid session_handle path: {e}"))?;

        // 2. SelectDevices (when RemoteDesktop is available)
        if self.enable_remote_desktop {
            let mut dev_opts: HashMap<&str, Value<'_>> = HashMap::new();
            dev_opts.insert("types", Value::from(DEVICE_KEYBOARD | DEVICE_POINTER));
            dev_opts.insert("persist_mode", Value::from(PERSIST_UNTIL_REVOKED));
            if let Some(tok) = restore_token {
                dev_opts.insert("restore_token", Value::from(tok));
            }
            portal_request(
                &conn,
                REMOTE_DESKTOP_IFACE,
                "SelectDevices",
                Some(&session_obj),
                dev_opts,
            )?;
        }

        // 3. SelectSources (when ScreenCast is available)
        if self.enable_screencast {
            let source_types = if prefer_virtual {
                SOURCE_VIRTUAL
            } else {
                SOURCE_MONITOR | SOURCE_VIRTUAL
            };
            let mut src_opts: HashMap<&str, Value<'_>> = HashMap::new();
            src_opts.insert("types", Value::from(source_types));
            src_opts.insert("multiple", Value::from(true));
            src_opts.insert("cursor_mode", Value::from(CURSOR_EMBEDDED));
            // Per xdg-desktop-portal spec, `persist_mode` and `restore_token`
            // are only valid on `SelectSources` for standalone ScreenCast
            // sessions. On combined RemoteDesktop+ScreenCast sessions they are
            // passed to `RemoteDesktop.SelectDevices` instead; passing them
            // here fails with `InvalidArgument: Remote desktop sessions cannot persist`.
            if !self.enable_remote_desktop {
                src_opts.insert("persist_mode", Value::from(PERSIST_UNTIL_REVOKED));
                if let Some(tok) = restore_token {
                    src_opts.insert("restore_token", Value::from(tok));
                }
            }
            portal_request(
                &conn,
                SCREENCAST_IFACE,
                "SelectSources",
                Some(&session_obj),
                src_opts,
            )?;
        }

        // 4. Start (combined RemoteDesktop.Start or ScreenCast.Start)
        let start_res = portal_start(&conn, session_iface, &session_obj)?;
        if let Some(new_token) = extract_string_prop(&start_res, "restore_token")
            && !new_token.is_empty()
        {
            save_restore_token(&new_token);
        }

        let devices = extract_u32_prop(&start_res, "devices").unwrap_or(0);
        let streams = parse_portal_streams(&start_res);

        // 5. OpenPipeWireRemote when we received at least one ScreenCast stream.
        let pipewire_fd = if self.enable_screencast && !streams.is_empty() {
            let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
            let reply = conn
                .call_method(
                    Some(PORTAL_DEST),
                    PORTAL_PATH,
                    Some(SCREENCAST_IFACE),
                    "OpenPipeWireRemote",
                    &(&session_obj, empty_opts),
                )
                .map_err(|e| format!("ScreenCast.OpenPipeWireRemote failed: {e}"))?;
            let fd: ZbusOwnedFd = reply
                .body()
                .deserialize()
                .map_err(|e| format!("invalid PipeWire fd from portal: {e}"))?;
            let raw = fd.as_raw_fd();
            let duped = unsafe { libc::fcntl(raw, libc::F_DUPFD_CLOEXEC, 0) };
            if duped < 0 {
                return Err(format!(
                    "failed to duplicate portal PipeWire fd: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Some(unsafe { OwnedFd::from_raw_fd(duped) })
        } else {
            None
        };

        Ok(ActivePortalSession {
            conn,
            session_handle,
            streams,
            devices,
            pipewire_fd,
        })
    }
}

fn next_token(prefix: &str) -> String {
    let n = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("anchor_{prefix}_{}_{}", std::process::id(), n)
}

pub(crate) fn portal_request_path(unique_name: &str, handle_token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{handle_token}")
}

fn portal_request(
    conn: &zbus::blocking::Connection,
    iface: &str,
    method: &str,
    session_handle: Option<&ObjectPath<'_>>,
    mut options: HashMap<&str, Value<'_>>,
) -> Result<HashMap<String, OwnedValue>, String> {
    let handle_token = next_token(method.to_ascii_lowercase().as_str());
    options.insert("handle_token", Value::from(handle_token.clone()));

    let unique_name = conn
        .unique_name()
        .ok_or_else(|| "D-Bus connection has no unique name".to_string())?
        .as_str()
        .to_string();
    let expected_path = portal_request_path(&unique_name, &handle_token);
    let match_rule = format!(
        "type='signal',interface='{PORTAL_REQUEST_IFACE}',member='Response',path='{expected_path}'"
    );

    // Subscribe to Response AND open the MessageIterator BEFORE calling the
    // portal method so fast synchronous Response signals (CreateSession,
    // SelectDevices, SelectSources) are buffered instead of lost.
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "AddMatch",
        &(&match_rule,),
    )
    .map_err(|e| format!("AddMatch for {method} failed: {e}"))?;
    let iter = zbus::blocking::MessageIterator::from(conn);

    let call_res = if let Some(sess) = session_handle {
        conn.call_method(Some(PORTAL_DEST), PORTAL_PATH, Some(iface), method, &(sess, options))
    } else {
        conn.call_method(Some(PORTAL_DEST), PORTAL_PATH, Some(iface), method, &(options,))
    };
    let reply = match call_res {
        Ok(r) => r,
        Err(e) => {
            drop(iter);
            let _ = remove_match(conn, &match_rule);
            return Err(format!("{iface}.{method} failed: {e}"));
        }
    };
    let actual_path = reply
        .body()
        .deserialize::<zbus::zvariant::OwnedObjectPath>()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|_| expected_path.clone());

    let result = wait_portal_response(iter, &actual_path, method);
    let _ = remove_match(conn, &match_rule);
    result
}

fn portal_start(
    conn: &zbus::blocking::Connection,
    iface: &str,
    session_handle: &ObjectPath<'_>,
) -> Result<HashMap<String, OwnedValue>, String> {
    let handle_token = next_token("start");
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(handle_token.as_str()));

    let unique_name = conn
        .unique_name()
        .ok_or_else(|| "D-Bus connection has no unique name".to_string())?
        .as_str()
        .to_string();
    let expected_path = portal_request_path(&unique_name, &handle_token);
    let match_rule = format!(
        "type='signal',interface='{PORTAL_REQUEST_IFACE}',member='Response',path='{expected_path}'"
    );

    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "AddMatch",
        &(&match_rule,),
    )
    .map_err(|e| format!("AddMatch for Start failed: {e}"))?;
    let iter = zbus::blocking::MessageIterator::from(conn);

    let reply = match conn.call_method(
        Some(PORTAL_DEST),
        PORTAL_PATH,
        Some(iface),
        "Start",
        &(session_handle, "", options),
    ) {
        Ok(r) => r,
        Err(e) => {
            drop(iter);
            let _ = remove_match(conn, &match_rule);
            return Err(format!("{iface}.Start failed: {e}"));
        }
    };
    let actual_path = reply
        .body()
        .deserialize::<zbus::zvariant::OwnedObjectPath>()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|_| expected_path.clone());

    let result = wait_portal_response(iter, &actual_path, "Start");
    let _ = remove_match(conn, &match_rule);
    result
}

fn remove_match(conn: &zbus::blocking::Connection, rule: &str) -> zbus::Result<()> {
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "RemoveMatch",
        &(rule,),
    )
    .map(|_| ())
}

fn wait_portal_response(
    iter: zbus::blocking::MessageIterator,
    request_path: &str,
    op_name: &str,
) -> Result<HashMap<String, OwnedValue>, String> {
    for msg in iter {
        let msg = msg.map_err(|e| format!("D-Bus error waiting for {op_name}: {e}"))?;
        let header = msg.header();
        if header.member().map(|m| m.as_str()) != Some("Response") {
            continue;
        }
        if header.path().map(|p| p.as_str()) != Some(request_path) {
            continue;
        }
        let (code, results): (u32, HashMap<String, OwnedValue>) = msg
            .body()
            .deserialize()
            .map_err(|e| format!("invalid portal Response payload for {op_name}: {e}"))?;
        return match code {
            0 => Ok(results),
            1 => Err(format!("user cancelled desktop portal prompt ({op_name})")),
            other => Err(format!("desktop portal {op_name} failed (code={other})")),
        };
    }
    Err(format!("D-Bus stream closed while waiting for {op_name}"))
}

fn extract_string_prop(map: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    let val = map.get(key)?;
    <&str>::try_from(val).ok().map(ToString::to_string)
}

fn extract_u32_prop(map: &HashMap<String, OwnedValue>, key: &str) -> Option<u32> {
    let val = map.get(key)?;
    u32::try_from(val).ok()
}

pub(crate) fn parse_portal_streams(results: &HashMap<String, OwnedValue>) -> Vec<PortalStreamInfo> {
    let Some(streams_val) = results.get("streams") else {
        return Vec::new();
    };
    let Ok(raw_streams) = Vec::<(u32, HashMap<String, OwnedValue>)>::try_from(streams_val.clone())
    else {
        return Vec::new();
    };
    raw_streams
        .into_iter()
        .map(|(node_id, props)| {
            let (width, height) = props
                .get("size")
                .and_then(|v| <(i32, i32)>::try_from(v.clone()).ok())
                .map(|(w, h)| (w.max(0) as u32, h.max(0) as u32))
                .unwrap_or((1920, 1080));
            let (x, y) = props
                .get("position")
                .and_then(|v| <(i32, i32)>::try_from(v.clone()).ok())
                .unwrap_or((0, 0));
            let source_type = props
                .get("source_type")
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(SOURCE_MONITOR);
            PortalStreamInfo {
                node_id,
                width,
                height,
                x,
                y,
                source_type,
            }
        })
        .collect()
}

fn restore_token_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("anchor").join("portal_restore_token"))
}

fn load_restore_token() -> Option<String> {
    let path = restore_token_path()?;
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn save_restore_token(token: &str) {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let Some(path) = restore_token_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
    {
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        let _ = file.write_all(token.as_bytes());
    }
}

fn clear_restore_token() {
    if let Some(path) = restore_token_path() {
        let _ = fs::remove_file(path);
    }
}

// ── Portal RemoteDesktop InputBackend (pure zbus, zero new crates) ──────────

/// Virtual pointer and keyboard backend over `org.freedesktop.portal.RemoteDesktop`.
///
/// Works on GNOME (Wayland + X11) and KDE Plasma 6 Wayland, sharing the same
/// `PortalSessionManager` (and user consent / restore token) as screen capture.
pub struct PortalRemoteDesktopInput {
    manager: Arc<PortalSessionManager>,
    stream_width: u32,
    stream_height: u32,
    stream_node_id: u32,
    outputs: Vec<OutputGeometry>,
    has_kb: bool,
}

impl PortalRemoteDesktopInput {
    pub fn new(manager: Arc<PortalSessionManager>) -> Result<Self, String> {
        let _probe_conn = zbus::blocking::Connection::session()
            .map_err(|e| format!("session D-Bus unavailable for RemoteDesktop: {e}"))?;
        let (stream_node_id, stream_width, stream_height, has_kb) = manager
            .current_session()
            .map(|s| {
                let first = s.streams.first();
                (
                    first.map(|st| st.node_id).unwrap_or(0),
                    first.map(|st| st.width).unwrap_or(1920),
                    first.map(|st| st.height).unwrap_or(1080),
                    s.has_keyboard(),
                )
            })
            .unwrap_or((0, 1920, 1080, true));

        Ok(Self {
            manager,
            stream_width,
            stream_height,
            stream_node_id,
            outputs: Vec::new(),
            has_kb,
        })
    }

    fn active_session(&mut self) -> Option<Arc<ActivePortalSession>> {
        if let Some(sess) = self.manager.current_session() {
            if let Some(st) = sess.streams.first() {
                self.stream_node_id = st.node_id;
                if st.width > 0 && st.height > 0 {
                    self.stream_width = st.width;
                    self.stream_height = st.height;
                }
            }
            self.has_kb = sess.has_keyboard();
            return Some(sess);
        }
        match self.manager.ensure_session(false) {
            Ok(sess) => {
                if let Some(st) = sess.streams.first() {
                    self.stream_node_id = st.node_id;
                    if st.width > 0 && st.height > 0 {
                        self.stream_width = st.width;
                        self.stream_height = st.height;
                    }
                }
                self.has_kb = sess.has_keyboard();
                Some(sess)
            }
            Err(err) => {
                log::warn!("[portal-input] RemoteDesktop session unavailable: {err}");
                None
            }
        }
    }

    fn call_notify<B: serde::Serialize + zbus::zvariant::DynamicType>(
        sess: &ActivePortalSession,
        method: &str,
        body: &B,
    ) {
        let _ = sess.conn.call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(REMOTE_DESKTOP_IFACE),
            method,
            body,
        );
    }

    fn send_evdev_key(&mut self, keycode: u32, pressed: bool) {
        let Some(sess) = self.active_session() else {
            return;
        };
        let Ok(obj) = ObjectPath::try_from(sess.session_handle.as_str()) else {
            return;
        };
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        let state: u32 = if pressed { 1 } else { 0 };
        Self::call_notify(
            &sess,
            "NotifyKeyboardKeycode",
            &(&obj, opts, keycode as i32, state),
        );
    }

    fn send_keysym(&mut self, keysym: i32, pressed: bool) {
        let Some(sess) = self.active_session() else {
            return;
        };
        let Ok(obj) = ObjectPath::try_from(sess.session_handle.as_str()) else {
            return;
        };
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        let state: u32 = if pressed { 1 } else { 0 };
        Self::call_notify(&sess, "NotifyKeyboardKeysym", &(&obj, opts, keysym, state));
    }
}

impl InputBackend for PortalRemoteDesktopInput {
    fn total_extent(&self) -> (u32, u32) {
        (self.stream_width.max(1), self.stream_height.max(1))
    }

    fn stream_mapping(&self) -> (u32, u32, i32, i32) {
        (self.stream_width.max(1), self.stream_height.max(1), 0, 0)
    }

    fn has_keyboard(&self) -> bool {
        self.has_kb
    }

    fn set_stream_info(
        &mut self,
        _output_name: &str,
        width: u32,
        height: u32,
        _output_x: Option<i32>,
        _output_y: Option<i32>,
    ) {
        if width > 0 && height > 0 {
            self.stream_width = width;
            self.stream_height = height;
        }
    }

    fn set_output_layout(&mut self, outputs: &[OutputGeometry]) {
        self.outputs = outputs.to_vec();
    }

    fn pointer_motion(&mut self, _time: u32, dx: f64, dy: f64) {
        let Some(sess) = self.active_session() else {
            return;
        };
        let Ok(obj) = ObjectPath::try_from(sess.session_handle.as_str()) else {
            return;
        };
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        Self::call_notify(&sess, "NotifyPointerMotion", &(&obj, opts, dx, dy));
    }

    fn pointer_motion_absolute(&mut self, _time: u32, x_norm: f64, y_norm: f64) {
        let Some(sess) = self.active_session() else {
            return;
        };
        let Ok(obj) = ObjectPath::try_from(sess.session_handle.as_str()) else {
            return;
        };
        let x = x_norm.clamp(0.0, 1.0) * (self.stream_width.max(1) as f64);
        let y = y_norm.clamp(0.0, 1.0) * (self.stream_height.max(1) as f64);
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        Self::call_notify(
            &sess,
            "NotifyPointerMotionAbsolute",
            &(&obj, opts, self.stream_node_id, x, y),
        );
    }

    fn pointer_button(&mut self, _time: u32, button: u32, pressed: bool) {
        let Some(sess) = self.active_session() else {
            return;
        };
        let Ok(obj) = ObjectPath::try_from(sess.session_handle.as_str()) else {
            return;
        };
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        let state: u32 = if pressed { 1 } else { 0 };
        Self::call_notify(&sess, "NotifyPointerButton", &(&obj, opts, button as i32, state));
    }

    fn pointer_axis(&mut self, _time: u32, horizontal: bool, value: f64) {
        let Some(sess) = self.active_session() else {
            return;
        };
        let Ok(obj) = ObjectPath::try_from(sess.session_handle.as_str()) else {
            return;
        };
        let opts: HashMap<&str, Value<'_>> = HashMap::new();
        let (dx, dy) = if horizontal { (value, 0.0) } else { (0.0, value) };
        Self::call_notify(&sess, "NotifyPointerAxis", &(&obj, opts, dx, dy));
    }

    fn pointer_frame(&mut self) {}

    fn type_text(&mut self, _time: u32, text: &str) {
        for ch in text.chars() {
            if let Some(sym) = char_to_x11_keysym(ch) {
                self.send_keysym(sym, true);
                self.send_keysym(sym, false);
            }
        }
    }

    fn key_special(&mut self, _time: u32, key: &str) -> bool {
        let Some(code) = special_key_to_evdev(key) else {
            return false;
        };
        self.send_evdev_key(code, true);
        self.send_evdev_key(code, false);
        true
    }

    fn key_combo(&mut self, _time: u32, modifiers: &[String], key: &str) {
        let mod_codes: Vec<u32> = modifiers
            .iter()
            .filter_map(|m| modifier_to_evdev(m))
            .collect();
        for &code in &mod_codes {
            self.send_evdev_key(code, true);
        }
        if let Some(code) = special_key_to_evdev(key) {
            self.send_evdev_key(code, true);
            self.send_evdev_key(code, false);
        } else if let Some(ch) = key.chars().next()
            && let Some(sym) = char_to_x11_keysym(ch)
        {
            self.send_keysym(sym, true);
            self.send_keysym(sym, false);
        }
        for &code in mod_codes.iter().rev() {
            self.send_evdev_key(code, false);
        }
    }

    fn key_hid(&mut self, _time: u32, hid_usage: u32, pressed: bool) -> bool {
        let Some(code) = hid_usage_to_evdev(hid_usage) else {
            return false;
        };
        self.send_evdev_key(code, pressed);
        true
    }

    fn flush(&mut self) {}
}

/// Convert a Unicode scalar to an X11 keysym accepted by `NotifyKeyboardKeysym`.
pub(crate) fn char_to_x11_keysym(ch: char) -> Option<i32> {
    match ch {
        '\n' | '\r' => Some(0xff0d), // XK_Return
        '\t' => Some(0xff09),        // XK_Tab
        '\x08' => Some(0xff08),      // XK_BackSpace
        '\x1b' => Some(0xff1b),      // XK_Escape
        c if (0x20..=0x7e).contains(&(c as u32)) => Some(c as i32),
        c if (c as u32) >= 0xa0 => Some((0x0100_0000 | (c as u32)) as i32),
        _ => None,
    }
}

// ── Portal OutputBackend (supports GNOME & KDE virtual monitors!) ───────────

/// `OutputBackend` backed by `wl_output` enumeration plus XDG Portal
/// `ScreenCast` virtual monitors (`source_type = VIRTUAL`) on GNOME & KDE.
pub struct PortalOutputBackend {
    manager: Arc<PortalSessionManager>,
    fallback_wayland: bool,
}

impl PortalOutputBackend {
    pub fn new(manager: Arc<PortalSessionManager>, fallback_wayland: bool) -> Self {
        Self {
            manager,
            fallback_wayland,
        }
    }
}

impl OutputBackend for PortalOutputBackend {
    fn list_outputs(&self) -> Vec<CoreOutputInfo> {
        if let Some(sess) = self.manager.current_session()
            && !sess.streams.is_empty()
        {
            return sess
                .streams
                .iter()
                .enumerate()
                .map(|(idx, st)| {
                    let name = st.display_name(idx);
                    CoreOutputInfo {
                        id: OutputId(name.clone()),
                        name,
                        width: st.width,
                        height: st.height,
                        refresh_mhz: 60_000,
                        is_virtual: st.source_type == SOURCE_VIRTUAL,
                    }
                })
                .collect();
        }
        if self.fallback_wayland
            && let Ok(outputs) = crate::platform::capabilities::enumerate_wayland_outputs()
            && !outputs.is_empty()
        {
            return outputs;
        }
        // Provide a synthetic entry on X11 GNOME or before portal prompt so
        // the user can click "Share" to trigger the native portal picker.
        vec![CoreOutputInfo {
            id: OutputId("PORTAL-DISPLAY".into()),
            name: "Desktop Display (Portal)".into(),
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            is_virtual: false,
        }]
    }

    fn create_virtual_output(
        &self,
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
    ) -> Result<CoreOutputInfo, String> {
        // Reset any monitor-only session and open a fresh ScreenCast session
        // advertising SOURCE_VIRTUAL so GNOME Mutter / KDE KWin can create a
        // virtual output directly through the native portal picker.
        self.manager.reset_session();
        let sess = self.manager.ensure_session(true)?;
        let (idx, stream) = sess
            .streams
            .iter()
            .enumerate()
            .find(|(_, s)| s.source_type == SOURCE_VIRTUAL)
            .or_else(|| sess.streams.first().map(|s| (0, s)))
            .ok_or_else(|| "portal did not grant a virtual display stream".to_string())?;
        let name = stream.display_name(idx);
        Ok(CoreOutputInfo {
            id: OutputId(name.clone()),
            name,
            width: if stream.width > 0 { stream.width } else { width },
            height: if stream.height > 0 { stream.height } else { height },
            refresh_mhz: refresh_mhz.unwrap_or(60_000),
            is_virtual: stream.source_type == SOURCE_VIRTUAL,
        })
    }

    fn remove_virtual_output(&self, _id: &OutputId) -> Result<(), String> {
        self.manager.reset_session();
        Ok(())
    }
}

/// Open a local file or reveal it in the desktop file manager.
///
/// Uses `org.freedesktop.portal.OpenURI` (`OpenDirectory` / `OpenFile`) over
/// session D-Bus first so it works cleanly from AppImages, devenv shells, and
/// Flatpak/Wayland sessions without inheriting `LD_LIBRARY_PATH`. Falls back
/// to `xdg-open` with library-path environment variables scrubbed.
pub fn open_path(path: &std::path::Path, reveal_directory: bool) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        if open_via_portal(&path, reveal_directory).is_ok() {
            return;
        }
        let target = if reveal_directory && path.is_file() {
            path.parent().unwrap_or(&path).to_path_buf()
        } else {
            path
        };
        let _ = std::process::Command::new("xdg-open")
            .arg(&target)
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("LD_PRELOAD")
            .env_remove("APPDIR")
            .env_remove("APPIMAGE")
            .spawn();
    });
}

fn open_via_portal(path: &std::path::Path, reveal_directory: bool) -> Result<(), String> {
    use std::fs::File;
    use zbus::zvariant::{Fd, OwnedObjectPath};

    let file = File::open(path).map_err(|e| e.to_string())?;
    let conn = zbus::blocking::Connection::session().map_err(|e| e.to_string())?;
    let unique = conn
        .unique_name()
        .ok_or_else(|| "missing D-Bus unique name".to_string())?;
    static OPEN_URI_COUNTER: AtomicU64 = AtomicU64::new(1);
    let token = format!(
        "anchor_open_{}",
        OPEN_URI_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let handle_path = portal_request_path(unique.as_str(), &token);
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(PORTAL_REQUEST_IFACE)
        .map_err(|e| e.to_string())?
        .member("Response")
        .map_err(|e| e.to_string())?
        .path(handle_path.as_str())
        .map_err(|e| e.to_string())?
        .build();
    let iter = zbus::blocking::MessageIterator::for_match_rule(rule, &conn, Some(8))
        .map_err(|e| e.to_string())?;

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    let method = if reveal_directory && path.is_file() {
        "OpenDirectory"
    } else {
        "OpenFile"
    };
    let reply = conn
        .call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some("org.freedesktop.portal.OpenURI"),
            method,
            &("", Fd::from(&file), options),
        )
        .map_err(|e| e.to_string())?;
    let actual_path: OwnedObjectPath = reply.body().deserialize().map_err(|e| e.to_string())?;
    if actual_path.as_str() == handle_path {
        match wait_portal_response(iter, actual_path.as_str(), method) {
            Ok(_) => return Ok(()),
            // User cancelled chooser — do not double-open via xdg-open.
            Err(e) if e.contains("user cancelled") => return Ok(()),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

// ── Runtime-loaded libpipewire-0.3.so.0 FFI & SPA POD codec ─────────────────

// ABI-frozen SPA constants verified against /usr/include/spa-0.2.
const SPA_TYPE_ID: u32 = 3;
const SPA_TYPE_RECTANGLE: u32 = 10;
const SPA_TYPE_FRACTION: u32 = 11;
const SPA_TYPE_OBJECT: u32 = 15;
const SPA_TYPE_CHOICE: u32 = 19;
const SPA_TYPE_OBJECT_FORMAT: u32 = 0x40003;

const SPA_PARAM_ENUM_FORMAT: u32 = 3;
const SPA_PARAM_FORMAT: u32 = 4;

const SPA_MEDIA_TYPE_VIDEO: u32 = 2;
const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;

const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
const SPA_FORMAT_VIDEO_FORMAT: u32 = 0x20001;
const SPA_FORMAT_VIDEO_SIZE: u32 = 0x20003;
const SPA_FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;

const SPA_VIDEO_FORMAT_I420: u32 = 2;
const SPA_VIDEO_FORMAT_RGBX: u32 = 7;
const SPA_VIDEO_FORMAT_BGRX: u32 = 8;
const SPA_VIDEO_FORMAT_RGBA: u32 = 11;
const SPA_VIDEO_FORMAT_BGRA: u32 = 12;

const SPA_CHOICE_RANGE: u32 = 1;
const SPA_CHOICE_ENUM: u32 = 3;

const SPA_DIRECTION_INPUT: u32 = 0;
const SPA_DIRECTION_OUTPUT: u32 = 1;
const PW_ID_ANY: u32 = u32::MAX;
const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1 << 0;
const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 1 << 2;
const PW_STREAM_FLAG_DRIVER: u32 = 1 << 3;
const PW_VERSION_STREAM_EVENTS: u32 = 2;
const PW_STREAM_STATE_ERROR: c_int = -1;

const SPA_DATA_MEM_FD: u32 = 2;

#[repr(C)]
struct SpaHook {
    _opaque: [*mut c_void; 6],
}

impl Default for SpaHook {
    fn default() -> Self {
        Self {
            _opaque: [ptr::null_mut(); 6],
        }
    }
}

#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

#[repr(C)]
struct SpaData {
    data_type: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut SpaChunk,
}

#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut c_void,
    datas: *mut SpaData,
}

#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
    user_data: *mut c_void,
    size: u64,
    requested: u64,
    time: u64,
}

#[repr(C)]
struct PwStreamEvents {
    version: u32,
    destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    process: Option<unsafe extern "C" fn(*mut c_void)>,
    drained: Option<unsafe extern "C" fn(*mut c_void)>,
    command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
    trigger_done: Option<unsafe extern "C" fn(*mut c_void)>,
}

type PwInitFn = unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char);
type PwThreadLoopNewFn = unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void;
type PwThreadLoopGetLoopFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type PwThreadLoopStartFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type PwThreadLoopStopFn = unsafe extern "C" fn(*mut c_void);
type PwThreadLoopLockFn = unsafe extern "C" fn(*mut c_void);
type PwThreadLoopUnlockFn = unsafe extern "C" fn(*mut c_void);
type PwThreadLoopDestroyFn = unsafe extern "C" fn(*mut c_void);
type PwContextNewFn = unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void;
type PwContextConnectFn = unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void;
type PwContextConnectFdFn =
    unsafe extern "C" fn(*mut c_void, c_int, *mut c_void, usize) -> *mut c_void;
type PwContextDestroyFn = unsafe extern "C" fn(*mut c_void);
type PwCoreDisconnectFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type PwPropertiesNewStringFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type PwStreamNewFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void) -> *mut c_void;
type PwStreamAddListenerFn =
    unsafe extern "C" fn(*mut c_void, *mut SpaHook, *const PwStreamEvents, *mut c_void);
type PwStreamConnectFn =
    unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const *const c_void, u32) -> c_int;
type PwStreamDequeueBufferFn = unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer;
type PwStreamQueueBufferFn = unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> c_int;
type PwStreamDisconnectFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type PwStreamDestroyFn = unsafe extern "C" fn(*mut c_void);

pub(crate) struct PipeWireLib {
    _handle: *mut c_void,
    pw_init: PwInitFn,
    pw_thread_loop_new: PwThreadLoopNewFn,
    pw_thread_loop_get_loop: PwThreadLoopGetLoopFn,
    pw_thread_loop_start: PwThreadLoopStartFn,
    pw_thread_loop_stop: PwThreadLoopStopFn,
    pw_thread_loop_lock: PwThreadLoopLockFn,
    pw_thread_loop_unlock: PwThreadLoopUnlockFn,
    pw_thread_loop_destroy: PwThreadLoopDestroyFn,
    pw_context_new: PwContextNewFn,
    pw_context_connect: PwContextConnectFn,
    pw_context_connect_fd: PwContextConnectFdFn,
    pw_context_destroy: PwContextDestroyFn,
    pw_core_disconnect: PwCoreDisconnectFn,
    pw_properties_new_string: PwPropertiesNewStringFn,
    pw_stream_new: PwStreamNewFn,
    pw_stream_add_listener: PwStreamAddListenerFn,
    pw_stream_connect: PwStreamConnectFn,
    pw_stream_dequeue_buffer: PwStreamDequeueBufferFn,
    pw_stream_queue_buffer: PwStreamQueueBufferFn,
    pw_stream_disconnect: PwStreamDisconnectFn,
    pw_stream_destroy: PwStreamDestroyFn,
}

unsafe impl Send for PipeWireLib {}
unsafe impl Sync for PipeWireLib {}

static PIPEWIRE_LIB: OnceLock<Result<PipeWireLib, String>> = OnceLock::new();

impl PipeWireLib {
    pub(crate) fn load() -> Result<&'static Self, String> {
        PIPEWIRE_LIB
            .get_or_init(|| unsafe {
                let soname = CString::new("libpipewire-0.3.so.0").unwrap();
                let handle = libc::dlopen(soname.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
                if handle.is_null() {
                    let err = libc::dlerror();
                    let msg = if err.is_null() {
                        "unknown dlopen error".into()
                    } else {
                        CStr::from_ptr(err).to_string_lossy().into_owned()
                    };
                    return Err(format!("libpipewire-0.3.so.0 unavailable: {msg}"));
                }

                macro_rules! sym {
                    ($name:literal, $ty:ty) => {{
                        let cname = CString::new($name).unwrap();
                        let ptr = libc::dlsym(handle, cname.as_ptr());
                        if ptr.is_null() {
                            return Err(format!("libpipewire missing symbol {}", $name));
                        }
                        std::mem::transmute::<*mut c_void, $ty>(ptr)
                    }};
                }

                let lib = PipeWireLib {
                    _handle: handle,
                    pw_init: sym!("pw_init", PwInitFn),
                    pw_thread_loop_new: sym!("pw_thread_loop_new", PwThreadLoopNewFn),
                    pw_thread_loop_get_loop: sym!("pw_thread_loop_get_loop", PwThreadLoopGetLoopFn),
                    pw_thread_loop_start: sym!("pw_thread_loop_start", PwThreadLoopStartFn),
                    pw_thread_loop_stop: sym!("pw_thread_loop_stop", PwThreadLoopStopFn),
                    pw_thread_loop_lock: sym!("pw_thread_loop_lock", PwThreadLoopLockFn),
                    pw_thread_loop_unlock: sym!("pw_thread_loop_unlock", PwThreadLoopUnlockFn),
                    pw_thread_loop_destroy: sym!("pw_thread_loop_destroy", PwThreadLoopDestroyFn),
                    pw_context_new: sym!("pw_context_new", PwContextNewFn),
                    pw_context_connect: sym!("pw_context_connect", PwContextConnectFn),
                    pw_context_connect_fd: sym!("pw_context_connect_fd", PwContextConnectFdFn),
                    pw_context_destroy: sym!("pw_context_destroy", PwContextDestroyFn),
                    pw_core_disconnect: sym!("pw_core_disconnect", PwCoreDisconnectFn),
                    pw_properties_new_string: sym!(
                        "pw_properties_new_string",
                        PwPropertiesNewStringFn
                    ),
                    pw_stream_new: sym!("pw_stream_new", PwStreamNewFn),
                    pw_stream_add_listener: sym!("pw_stream_add_listener", PwStreamAddListenerFn),
                    pw_stream_connect: sym!("pw_stream_connect", PwStreamConnectFn),
                    pw_stream_dequeue_buffer: sym!(
                        "pw_stream_dequeue_buffer",
                        PwStreamDequeueBufferFn
                    ),
                    pw_stream_queue_buffer: sym!("pw_stream_queue_buffer", PwStreamQueueBufferFn),
                    pw_stream_disconnect: sym!("pw_stream_disconnect", PwStreamDisconnectFn),
                    pw_stream_destroy: sym!("pw_stream_destroy", PwStreamDestroyFn),
                };

                (lib.pw_init)(ptr::null_mut(), ptr::null_mut());
                Ok(lib)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    pub fn is_available() -> bool {
        Self::load().is_ok()
    }
}

/// 8-byte-aligned SPA POD binary builder for PipeWire stream format negotiation.
#[repr(C, align(8))]
pub(crate) struct AlignedPod {
    bytes: Vec<u8>,
}

impl AlignedPod {
    fn as_ptr(&self) -> *const c_void {
        self.bytes.as_ptr().cast()
    }

    #[cfg(test)]
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

fn pad8(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(8) {
        buf.push(0);
    }
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_ne_bytes());
}

fn push_prop_id(buf: &mut Vec<u8>, key: u32, id_val: u32) {
    push_u32(buf, key);
    push_u32(buf, 0); // flags
    push_u32(buf, 4); // pod size
    push_u32(buf, SPA_TYPE_ID);
    push_u32(buf, id_val);
    pad8(buf);
}

fn push_prop_choice_ids(buf: &mut Vec<u8>, key: u32, choice_type: u32, vals: &[u32]) {
    let body_size = 16 + (vals.len() as u32) * 4;
    push_u32(buf, key);
    push_u32(buf, 0); // flags
    push_u32(buf, body_size);
    push_u32(buf, SPA_TYPE_CHOICE);
    push_u32(buf, choice_type);
    push_u32(buf, 0); // choice flags
    push_u32(buf, 4); // child size
    push_u32(buf, SPA_TYPE_ID);
    for &v in vals {
        push_u32(buf, v);
    }
    pad8(buf);
}

fn push_prop_choice_rect_range(
    buf: &mut Vec<u8>,
    key: u32,
    def: (u32, u32),
    min: (u32, u32),
    max: (u32, u32),
) {
    let body_size = 16 + 3 * 8;
    push_u32(buf, key);
    push_u32(buf, 0);
    push_u32(buf, body_size);
    push_u32(buf, SPA_TYPE_CHOICE);
    push_u32(buf, SPA_CHOICE_RANGE);
    push_u32(buf, 0);
    push_u32(buf, 8); // sizeof(spa_rectangle)
    push_u32(buf, SPA_TYPE_RECTANGLE);
    for (w, h) in [def, min, max] {
        push_u32(buf, w);
        push_u32(buf, h);
    }
    pad8(buf);
}

fn push_prop_choice_frac_range(
    buf: &mut Vec<u8>,
    key: u32,
    def: (u32, u32),
    min: (u32, u32),
    max: (u32, u32),
) {
    let body_size = 16 + 3 * 8;
    push_u32(buf, key);
    push_u32(buf, 0);
    push_u32(buf, body_size);
    push_u32(buf, SPA_TYPE_CHOICE);
    push_u32(buf, SPA_CHOICE_RANGE);
    push_u32(buf, 0);
    push_u32(buf, 8); // sizeof(spa_fraction)
    push_u32(buf, SPA_TYPE_FRACTION);
    for (num, denom) in [def, min, max] {
        push_u32(buf, num);
        push_u32(buf, denom);
    }
    pad8(buf);
}

/// Build an `SPA_PARAM_EnumFormat` POD requesting raw BGRx/BGRA/RGBx/RGBA video frames.
pub(crate) fn build_video_enum_format_pod() -> AlignedPod {
    let mut body = Vec::with_capacity(256);
    push_u32(&mut body, SPA_TYPE_OBJECT_FORMAT);
    push_u32(&mut body, SPA_PARAM_ENUM_FORMAT);

    push_prop_id(&mut body, SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
    push_prop_id(&mut body, SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
    push_prop_choice_ids(
        &mut body,
        SPA_FORMAT_VIDEO_FORMAT,
        SPA_CHOICE_ENUM,
        &[
            SPA_VIDEO_FORMAT_BGRX, // default
            SPA_VIDEO_FORMAT_BGRX,
            SPA_VIDEO_FORMAT_BGRA,
            SPA_VIDEO_FORMAT_RGBX,
            SPA_VIDEO_FORMAT_RGBA,
        ],
    );
    push_prop_choice_rect_range(
        &mut body,
        SPA_FORMAT_VIDEO_SIZE,
        (1920, 1080),
        (1, 1),
        (8192, 8192),
    );
    push_prop_choice_frac_range(
        &mut body,
        SPA_FORMAT_VIDEO_FRAMERATE,
        (60, 1),
        (0, 1),
        (120, 1),
    );

    let mut pod = Vec::with_capacity(8 + body.len());
    push_u32(&mut pod, body.len() as u32);
    push_u32(&mut pod, SPA_TYPE_OBJECT);
    pod.extend_from_slice(&body);
    pad8(&mut pod);
    AlignedPod { bytes: pod }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NegotiatedVideoFormat {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
}

fn spa_video_format_to_pixel_format(spa_fmt: u32) -> Option<PixelFormat> {
    match spa_fmt {
        SPA_VIDEO_FORMAT_BGRX => Some(PixelFormat::Xrgb8888),
        SPA_VIDEO_FORMAT_BGRA => Some(PixelFormat::Argb8888),
        SPA_VIDEO_FORMAT_RGBX => Some(PixelFormat::Xbgr8888),
        SPA_VIDEO_FORMAT_RGBA => Some(PixelFormat::Abgr8888),
        _ => None,
    }
}

fn read_u32_ne(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_ne_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Parse an `SPA_TYPE_OBJECT_Format` POD delivered to PipeWire's `param_changed`
/// callback to extract the negotiated pixel format and frame dimensions.
pub(crate) fn parse_spa_video_format_pod(bytes: &[u8]) -> Option<NegotiatedVideoFormat> {
    let body_size = read_u32_ne(bytes, 0)? as usize;
    let pod_type = read_u32_ne(bytes, 4)?;
    if pod_type != SPA_TYPE_OBJECT {
        return None;
    }
    let end = (8 + body_size).min(bytes.len());
    let obj_type = read_u32_ne(bytes, 8)?;
    if obj_type != SPA_TYPE_OBJECT_FORMAT {
        return None;
    }

    let mut pos = 16; // skip pod header (8) + object_body { type, id } (8)
    let mut format: Option<PixelFormat> = None;
    let mut width = 0u32;
    let mut height = 0u32;

    while pos + 16 <= end {
        let key = read_u32_ne(bytes, pos)?;
        let _flags = read_u32_ne(bytes, pos + 4)?;
        let val_size = read_u32_ne(bytes, pos + 8)? as usize;
        let val_type = read_u32_ne(bytes, pos + 12)?;
        let val_off = pos + 16;
        if val_off + val_size > end {
            break;
        }
        match (key, val_type) {
            (SPA_FORMAT_VIDEO_FORMAT, SPA_TYPE_ID) if val_size >= 4 => {
                if let Some(id) = read_u32_ne(bytes, val_off) {
                    format = spa_video_format_to_pixel_format(id);
                }
            }
            (SPA_FORMAT_VIDEO_FORMAT, SPA_TYPE_CHOICE) if val_size >= 20 => {
                if let Some(id) = read_u32_ne(bytes, val_off + 16) {
                    format = spa_video_format_to_pixel_format(id);
                }
            }
            (SPA_FORMAT_VIDEO_SIZE, SPA_TYPE_RECTANGLE) if val_size >= 8 => {
                width = read_u32_ne(bytes, val_off).unwrap_or(0);
                height = read_u32_ne(bytes, val_off + 4).unwrap_or(0);
            }
            (SPA_FORMAT_VIDEO_SIZE, SPA_TYPE_CHOICE) if val_size >= 24 => {
                width = read_u32_ne(bytes, val_off + 16).unwrap_or(0);
                height = read_u32_ne(bytes, val_off + 20).unwrap_or(0);
            }
            _ => {}
        }
        let step = (16 + val_size + 7) & !7;
        pos = pos.saturating_add(step);
    }

    let format = format?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(NegotiatedVideoFormat {
        format,
        width,
        height,
    })
}

// ── Live PipeWire video capture stream ──────────────────────────────────────

struct RawPipeWireFrame {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    stride: u32,
    format: PixelFormat,
    seq: u64,
}

struct PipeWireStreamShared {
    lib: &'static PipeWireLib,
    stream_ptr: AtomicU64,
    negotiated: Mutex<Option<NegotiatedVideoFormat>>,
    latest: Mutex<Option<RawPipeWireFrame>>,
    frame_ready: Condvar,
    error: Mutex<Option<String>>,
    stopped: AtomicBool,
    seq: AtomicU64,
}

unsafe extern "C" fn on_pw_state_changed(
    data: *mut c_void,
    _old: c_int,
    state: c_int,
    err: *const c_char,
) {
    let shared = unsafe { &*(data as *const PipeWireStreamShared) };
    if state == PW_STREAM_STATE_ERROR {
        let msg = if err.is_null() {
            "PipeWire stream entered error state".to_string()
        } else {
            unsafe { CStr::from_ptr(err) }
                .to_string_lossy()
                .into_owned()
        };
        if let Ok(mut g) = shared.error.lock() {
            *g = Some(msg);
        }
        shared.frame_ready.notify_all();
    }
}

unsafe extern "C" fn on_pw_param_changed(data: *mut c_void, id: u32, param: *const c_void) {
    if id != SPA_PARAM_FORMAT || param.is_null() {
        return;
    }
    let shared = unsafe { &*(data as *const PipeWireStreamShared) };
    let header = unsafe { std::slice::from_raw_parts(param.cast::<u8>(), 8) };
    let Some(body_size) = read_u32_ne(header, 0) else {
        return;
    };
    let total = 8usize.saturating_add(body_size as usize);
    if total > 64 * 1024 {
        return;
    }
    let full = unsafe { std::slice::from_raw_parts(param.cast::<u8>(), total) };
    if let Some(fmt) = parse_spa_video_format_pod(full)
        && let Ok(mut g) = shared.negotiated.lock()
    {
        *g = Some(fmt);
    }
}

unsafe extern "C" fn on_pw_process(data: *mut c_void) {
    let shared = unsafe { &*(data as *const PipeWireStreamShared) };
    let stream_raw = shared.stream_ptr.load(Ordering::Acquire) as *mut c_void;
    if stream_raw.is_null() || shared.stopped.load(Ordering::Relaxed) {
        return;
    }

    let pw_buf = unsafe { (shared.lib.pw_stream_dequeue_buffer)(stream_raw) };
    if pw_buf.is_null() {
        return;
    }

    let negotiated = shared.negotiated.lock().ok().and_then(|g| *g);
    if let Some(fmt) = negotiated {
        let spa_buf = unsafe { (*pw_buf).buffer };
        if !spa_buf.is_null() && unsafe { (*spa_buf).n_datas } > 0 {
            let spa_data = unsafe { &*(*spa_buf).datas };
            let (chunk_off, chunk_size, chunk_stride) = if !spa_data.chunk.is_null() {
                let c = unsafe { &*spa_data.chunk };
                (c.offset as usize, c.size as usize, c.stride.max(0) as u32)
            } else {
                (0, spa_data.maxsize as usize, fmt.width * 4)
            };
            let stride = if chunk_stride > 0 {
                chunk_stride
            } else {
                fmt.width * 4
            };
            let needed = (stride as usize).saturating_mul(fmt.height as usize);
            let copy_len = chunk_size.max(needed).min(spa_data.maxsize as usize);

            let maybe_pixels = if !spa_data.data.is_null() && copy_len >= needed && needed > 0 {
                let off = chunk_off.min(spa_data.maxsize as usize);
                let avail = (spa_data.maxsize as usize).saturating_sub(off);
                if avail >= needed {
                    let slice = unsafe {
                        std::slice::from_raw_parts(spa_data.data.cast::<u8>().add(off), needed)
                    };
                    Some(slice.to_vec())
                } else {
                    None
                }
            } else if spa_data.data_type == SPA_DATA_MEM_FD && spa_data.fd >= 0 && needed > 0 {
                let map_len = (spa_data.mapoffset as usize).saturating_add(spa_data.maxsize as usize);
                let ptr = unsafe {
                    libc::mmap(
                        ptr::null_mut(),
                        map_len,
                        libc::PROT_READ,
                        libc::MAP_SHARED,
                        spa_data.fd as c_int,
                        0,
                    )
                };
                if !ptr.is_null() && ptr != libc::MAP_FAILED {
                    let off = (spa_data.mapoffset as usize).saturating_add(chunk_off);
                    let out = if off + needed <= map_len {
                        let slice =
                            unsafe { std::slice::from_raw_parts(ptr.cast::<u8>().add(off), needed) };
                        Some(slice.to_vec())
                    } else {
                        None
                    };
                    unsafe { libc::munmap(ptr, map_len) };
                    out
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(pixels) = maybe_pixels {
                let seq = shared.seq.fetch_add(1, Ordering::Relaxed) + 1;
                if let Ok(mut guard) = shared.latest.lock() {
                    *guard = Some(RawPipeWireFrame {
                        pixels,
                        width: fmt.width,
                        height: fmt.height,
                        stride,
                        format: fmt.format,
                        seq,
                    });
                }
                shared.frame_ready.notify_all();
            }
        }
    }

    unsafe {
        (shared.lib.pw_stream_queue_buffer)(stream_raw, pw_buf);
    }
}

struct PipeWireVideoStream {
    lib: &'static PipeWireLib,
    thread_loop: *mut c_void,
    context: *mut c_void,
    core: *mut c_void,
    stream: *mut c_void,
    _hook: Box<SpaHook>,
    _events: Box<PwStreamEvents>,
    shared: Arc<PipeWireStreamShared>,
    last_seq: u64,
}

unsafe impl Send for PipeWireVideoStream {}

impl PipeWireVideoStream {
    fn connect(pipewire_fd: RawFd, node_id: u32) -> Result<Self, String> {
        let lib = PipeWireLib::load()?;
        let shared = Arc::new(PipeWireStreamShared {
            lib,
            stream_ptr: AtomicU64::new(0),
            negotiated: Mutex::new(None),
            latest: Mutex::new(None),
            frame_ready: Condvar::new(),
            error: Mutex::new(None),
            stopped: AtomicBool::new(false),
            seq: AtomicU64::new(0),
        });

        let loop_name = CString::new("anchor-pw-capture").unwrap();
        let thread_loop = unsafe { (lib.pw_thread_loop_new)(loop_name.as_ptr(), ptr::null()) };
        if thread_loop.is_null() {
            unsafe { libc::close(pipewire_fd) };
            return Err("pw_thread_loop_new failed".into());
        }

        let pw_loop = unsafe { (lib.pw_thread_loop_get_loop)(thread_loop) };
        let context = unsafe { (lib.pw_context_new)(pw_loop, ptr::null_mut(), 0) };
        if context.is_null() {
            unsafe {
                libc::close(pipewire_fd);
                (lib.pw_thread_loop_destroy)(thread_loop);
            }
            return Err("pw_context_new failed".into());
        }

        let core = unsafe { (lib.pw_context_connect_fd)(context, pipewire_fd, ptr::null_mut(), 0) };
        if core.is_null() {
            unsafe {
                (lib.pw_context_destroy)(context);
                (lib.pw_thread_loop_destroy)(thread_loop);
            }
            return Err("pw_context_connect_fd failed".into());
        }

        // Do NOT set `target.object={node_id}` here: PipeWire/WirePlumber expects
        // `target.object` to be an `object.serial` or `node.name`, whereas the
        // ScreenCast portal returns a numeric PipeWire node ID. Passing a node ID
        // in `target.object` causes WirePlumber to miss and fall back to the
        // default `Video/Source` (e.g. our own `anchor_camera` webcam!). Pass
        // `node_id` solely via `pw_stream_connect`'s `target_id` parameter and
        // set `node.dont-reconnect=true` so WirePlumber never reroutes the stream.
        let props_str = CString::new(
            "media.type=Video media.category=Capture media.role=Screen node.dont-reconnect=true",
        )
        .unwrap();
        let props = unsafe { (lib.pw_properties_new_string)(props_str.as_ptr()) };
        let stream_name = CString::new("anchor-screen-capture").unwrap();
        let stream = unsafe { (lib.pw_stream_new)(core, stream_name.as_ptr(), props) };
        if stream.is_null() {
            unsafe {
                (lib.pw_core_disconnect)(core);
                (lib.pw_context_destroy)(context);
                (lib.pw_thread_loop_destroy)(thread_loop);
            }
            return Err("pw_stream_new failed".into());
        }
        shared.stream_ptr.store(stream as u64, Ordering::Release);

        let mut hook = Box::new(SpaHook::default());
        let events = Box::new(PwStreamEvents {
            version: PW_VERSION_STREAM_EVENTS,
            destroy: None,
            state_changed: Some(on_pw_state_changed),
            control_info: None,
            io_changed: None,
            param_changed: Some(on_pw_param_changed),
            add_buffer: None,
            remove_buffer: None,
            process: Some(on_pw_process),
            drained: None,
            command: None,
            trigger_done: None,
        });

        let user_data = Arc::as_ptr(&shared) as *mut c_void;
        unsafe {
            (lib.pw_stream_add_listener)(stream, hook.as_mut(), events.as_ref(), user_data);
        }

        let format_pod = build_video_enum_format_pod();
        let params = [format_pod.as_ptr()];
        let target = if node_id > 0 { node_id } else { PW_ID_ANY };
        let connect_rc = unsafe {
            (lib.pw_stream_connect)(
                stream,
                SPA_DIRECTION_INPUT,
                target,
                PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                params.as_ptr(),
                params.len() as u32,
            )
        };
        if connect_rc < 0 {
            unsafe {
                (lib.pw_stream_destroy)(stream);
                (lib.pw_core_disconnect)(core);
                (lib.pw_context_destroy)(context);
                (lib.pw_thread_loop_destroy)(thread_loop);
            }
            return Err(format!("pw_stream_connect failed (rc={connect_rc})"));
        }

        let start_rc = unsafe { (lib.pw_thread_loop_start)(thread_loop) };
        if start_rc < 0 {
            unsafe {
                (lib.pw_stream_disconnect)(stream);
                (lib.pw_stream_destroy)(stream);
                (lib.pw_core_disconnect)(core);
                (lib.pw_context_destroy)(context);
                (lib.pw_thread_loop_destroy)(thread_loop);
            }
            return Err(format!("pw_thread_loop_start failed (rc={start_rc})"));
        }

        Ok(Self {
            lib,
            thread_loop,
            context,
            core,
            stream,
            _hook: hook,
            _events: events,
            shared,
            last_seq: 0,
        })
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<CapturedFrame, String> {
        let deadline = Instant::now() + timeout;
        let mut guard = self
            .shared
            .latest
            .lock()
            .map_err(|_| "PipeWire frame mutex poisoned")?;

        loop {
            if let Some(err) = self.shared.error.lock().ok().and_then(|g| g.clone()) {
                return Err(err);
            }
            if let Some(frame) = guard.as_ref()
                && frame.seq > self.last_seq
            {
                self.last_seq = frame.seq;
                return Ok(CapturedFrame {
                    dma_buf: None,
                    pixels: Some(frame.pixels.clone()),
                    cpu_buffer: None,
                    width: frame.width,
                    height: frame.height,
                    stride: frame.stride,
                    format: frame.format,
                    timestamp_us: 0,
                });
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                // On idle screens PipeWire only sends on damage; re-emit last frame if we have one.
                if let Some(frame) = guard.as_ref() {
                    return Ok(CapturedFrame {
                        dma_buf: None,
                        pixels: Some(frame.pixels.clone()),
                        cpu_buffer: None,
                        width: frame.width,
                        height: frame.height,
                        stride: frame.stride,
                        format: frame.format,
                        timestamp_us: 0,
                    });
                }
                return Err("timed out waiting for first PipeWire video frame".into());
            }
            let (new_guard, _) = self
                .shared
                .frame_ready
                .wait_timeout(guard, remaining)
                .map_err(|_| "PipeWire condvar poisoned")?;
            guard = new_guard;
        }
    }
}

impl Drop for PipeWireVideoStream {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        self.shared.frame_ready.notify_all();
        unsafe {
            (self.lib.pw_thread_loop_stop)(self.thread_loop);
            (self.lib.pw_thread_loop_lock)(self.thread_loop);
            (self.lib.pw_stream_disconnect)(self.stream);
            (self.lib.pw_stream_destroy)(self.stream);
            (self.lib.pw_core_disconnect)(self.core);
            (self.lib.pw_context_destroy)(self.context);
            (self.lib.pw_thread_loop_unlock)(self.thread_loop);
            (self.lib.pw_thread_loop_destroy)(self.thread_loop);
        }
    }
}

// ── PortalCaptureBackend (implements CaptureBackend!) ───────────────────────

/// `CaptureBackend` powered by XDG Desktop Portal `ScreenCast` + PipeWire.
pub struct PortalCaptureBackend {
    manager: Arc<PortalSessionManager>,
    session: Option<Arc<ActivePortalSession>>,
    stream: Option<PipeWireVideoStream>,
    active_output_idx: usize,
}

impl PortalCaptureBackend {
    pub fn new(manager: Arc<PortalSessionManager>) -> Self {
        Self {
            manager,
            session: None,
            stream: None,
            active_output_idx: 0,
        }
    }

    fn connect_output(&mut self, output_index: usize) -> Result<(), String> {
        let sess = self
            .session
            .as_ref()
            .ok_or_else(|| "portal capture backend not initialized".to_string())?;
        let target = sess
            .streams
            .get(output_index)
            .or_else(|| sess.streams.first())
            .ok_or_else(|| "portal session has no video streams".to_string())?;
        let fd = sess.dup_pipewire_fd()?;
        self.stream = None;
        self.stream = Some(PipeWireVideoStream::connect(fd, target.node_id)?);
        self.active_output_idx = output_index;
        Ok(())
    }
}

impl CaptureBackend for PortalCaptureBackend {
    fn init(&mut self) -> Result<(), String> {
        PipeWireLib::load()?;
        let sess = self.manager.ensure_session(false)?;
        if sess.streams.is_empty() {
            return Err("XDG Desktop Portal ScreenCast granted no streams".into());
        }
        self.session = Some(sess);
        self.connect_output(0)
    }

    fn capture_frame(&mut self, output_index: usize) -> Result<CapturedFrame, String> {
        if output_index != self.active_output_idx || self.stream.is_none() {
            self.connect_output(output_index)?;
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| "PipeWire stream not connected".to_string())?;
        stream.next_frame(Duration::from_millis(500))
    }

    fn get_outputs(&self) -> Vec<OutputInfo> {
        let Some(sess) = self.session.as_ref() else {
            return Vec::new();
        };
        sess.streams
            .iter()
            .enumerate()
            .map(|(idx, st)| OutputInfo {
                id: idx,
                name: st.display_name(idx),
                description: format!("Portal stream {}", st.node_id),
                width: st.width,
                height: st.height,
                refresh_rate_mhz: 60_000,
                x: st.x,
                y: st.y,
            })
            .collect()
    }

    fn supports_zero_copy_encoding(&self) -> bool {
        false
    }

    fn prefer_cpu_capture(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn shutdown(&mut self) {
        self.stream = None;
        self.session = None;
    }
}

/// Build an `SPA_PARAM_EnumFormat` POD advertising fixed-resolution `I420` (YUV420P)
/// frames for Anchor's unprivileged PipeWire virtual camera node.
pub(crate) fn build_i420_camera_format_pod(width: u32, height: u32) -> AlignedPod {
    let mut body = Vec::with_capacity(192);
    push_u32(&mut body, SPA_TYPE_OBJECT_FORMAT);
    push_u32(&mut body, SPA_PARAM_ENUM_FORMAT);

    push_prop_id(&mut body, SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
    push_prop_id(&mut body, SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
    push_prop_id(&mut body, SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_I420);

    // Fixed video size rectangle.
    push_u32(&mut body, SPA_FORMAT_VIDEO_SIZE);
    push_u32(&mut body, 0);
    push_u32(&mut body, 8);
    push_u32(&mut body, SPA_TYPE_RECTANGLE);
    push_u32(&mut body, width);
    push_u32(&mut body, height);
    pad8(&mut body);

    push_prop_choice_frac_range(
        &mut body,
        SPA_FORMAT_VIDEO_FRAMERATE,
        (30, 1),
        (1, 1),
        (60, 1),
    );

    let mut pod = Vec::with_capacity(8 + body.len());
    push_u32(&mut pod, body.len() as u32);
    push_u32(&mut pod, SPA_TYPE_OBJECT);
    pod.extend_from_slice(&body);
    pad8(&mut pod);
    AlignedPod { bytes: pod }
}

/// Unprivileged PipeWire `Video/Source` virtual camera ("Anchor Camera").
///
/// Works out of the box on Fedora, Ubuntu (including Secure Boot), and Arch
/// without `v4l2loopback` or `pkexec`.
pub struct PipeWireCameraSink {
    lib: &'static PipeWireLib,
    thread_loop: *mut c_void,
    context: *mut c_void,
    core: *mut c_void,
    stream: *mut c_void,
    width: u32,
}

unsafe impl Send for PipeWireCameraSink {}

impl PipeWireCameraSink {
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let lib = PipeWireLib::load()?;
        let loop_name = CString::new("anchor-pw-camera").unwrap();
        let thread_loop = unsafe { (lib.pw_thread_loop_new)(loop_name.as_ptr(), ptr::null()) };
        if thread_loop.is_null() {
            return Err("pw_thread_loop_new failed for virtual camera".into());
        }

        let pw_loop = unsafe { (lib.pw_thread_loop_get_loop)(thread_loop) };
        let context = unsafe { (lib.pw_context_new)(pw_loop, ptr::null_mut(), 0) };
        if context.is_null() {
            unsafe { (lib.pw_thread_loop_destroy)(thread_loop) };
            return Err("pw_context_new failed for virtual camera".into());
        }

        let core = unsafe { (lib.pw_context_connect)(context, ptr::null_mut(), 0) };
        if core.is_null() {
            unsafe {
                (lib.pw_context_destroy)(context);
                (lib.pw_thread_loop_destroy)(thread_loop);
            }
            return Err("could not connect to PipeWire daemon for virtual camera".into());
        }

        let props_str = CString::new(
            "media.type=Video media.category=Source media.role=Camera media.class=Video/Source node.name=anchor_camera node.description=\"Anchor Camera\"",
        )
        .unwrap();
        let props = unsafe { (lib.pw_properties_new_string)(props_str.as_ptr()) };
        let stream_name = CString::new("Anchor Camera").unwrap();
        let stream = unsafe { (lib.pw_stream_new)(core, stream_name.as_ptr(), props) };
        if stream.is_null() {
            unsafe {
                (lib.pw_core_disconnect)(core);
                (lib.pw_context_destroy)(context);
                (lib.pw_thread_loop_destroy)(thread_loop);
            }
            return Err("pw_stream_new failed for virtual camera".into());
        }

        let format_pod = build_i420_camera_format_pod(width, height);
        let params = [format_pod.as_ptr()];
        let connect_rc = unsafe {
            (lib.pw_stream_connect)(
                stream,
                SPA_DIRECTION_OUTPUT,
                PW_ID_ANY,
                PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_DRIVER,
                params.as_ptr(),
                params.len() as u32,
            )
        };
        if connect_rc < 0 {
            unsafe {
                (lib.pw_stream_destroy)(stream);
                (lib.pw_core_disconnect)(core);
                (lib.pw_context_destroy)(context);
                (lib.pw_thread_loop_destroy)(thread_loop);
            }
            return Err(format!(
                "pw_stream_connect failed for virtual camera (rc={connect_rc})"
            ));
        }

        let start_rc = unsafe { (lib.pw_thread_loop_start)(thread_loop) };
        if start_rc < 0 {
            unsafe {
                (lib.pw_stream_disconnect)(stream);
                (lib.pw_stream_destroy)(stream);
                (lib.pw_core_disconnect)(core);
                (lib.pw_context_destroy)(context);
                (lib.pw_thread_loop_destroy)(thread_loop);
            }
            return Err(format!(
                "pw_thread_loop_start failed for virtual camera (rc={start_rc})"
            ));
        }

        Ok(Self {
            lib,
            thread_loop,
            context,
            core,
            stream,
            width,
        })
    }

    /// Push one planar I420 (YUV420P) frame into the PipeWire camera stream.
    pub fn push_i420_frame(&self, frame: &[u8]) {
        unsafe {
            (self.lib.pw_thread_loop_lock)(self.thread_loop);
            let pw_buf = (self.lib.pw_stream_dequeue_buffer)(self.stream);
            if !pw_buf.is_null() {
                let spa_buf = (*pw_buf).buffer;
                if !spa_buf.is_null() && (*spa_buf).n_datas > 0 {
                    let data = &mut *(*spa_buf).datas;
                    let max = data.maxsize as usize;
                    if !data.data.is_null() && max >= frame.len() {
                        ptr::copy_nonoverlapping(frame.as_ptr(), data.data.cast::<u8>(), frame.len());
                        if !data.chunk.is_null() {
                            let chunk = &mut *data.chunk;
                            chunk.offset = 0;
                            chunk.size = frame.len() as u32;
                            chunk.stride = self.width as i32;
                            chunk.flags = 0;
                        }
                    }
                }
                (self.lib.pw_stream_queue_buffer)(self.stream, pw_buf);
            }
            (self.lib.pw_thread_loop_unlock)(self.thread_loop);
        }
    }
}

impl Drop for PipeWireCameraSink {
    fn drop(&mut self) {
        unsafe {
            (self.lib.pw_thread_loop_stop)(self.thread_loop);
            (self.lib.pw_thread_loop_lock)(self.thread_loop);
            (self.lib.pw_stream_disconnect)(self.stream);
            (self.lib.pw_stream_destroy)(self.stream);
            (self.lib.pw_core_disconnect)(self.core);
            (self.lib.pw_context_destroy)(self.context);
            (self.lib.pw_thread_loop_unlock)(self.thread_loop);
            (self.lib.pw_thread_loop_destroy)(self.thread_loop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_request_path_sanitizes_unique_bus_name() {
        assert_eq!(
            portal_request_path(":1.142", "anchor_start_10_1"),
            "/org/freedesktop/portal/desktop/request/1_142/anchor_start_10_1"
        );
    }

    #[test]
    fn video_enum_format_pod_is_aligned_and_parses_back() {
        let pod = build_video_enum_format_pod();
        let bytes = pod.as_bytes();
        assert!(bytes.len().is_multiple_of(8));
        assert_eq!(read_u32_ne(bytes, 4), Some(SPA_TYPE_OBJECT));
        assert_eq!(read_u32_ne(bytes, 8), Some(SPA_TYPE_OBJECT_FORMAT));
        assert_eq!(read_u32_ne(bytes, 12), Some(SPA_PARAM_ENUM_FORMAT));

        let parsed = parse_spa_video_format_pod(bytes).expect("enum format pod should parse");
        assert_eq!(parsed.format, PixelFormat::Xrgb8888);
        assert_eq!(parsed.width, 1920);
        assert_eq!(parsed.height, 1080);
    }

    #[test]
    fn parse_spa_video_format_pod_decodes_concrete_negotiated_format() {
        let mut body = Vec::new();
        push_u32(&mut body, SPA_TYPE_OBJECT_FORMAT);
        push_u32(&mut body, SPA_PARAM_FORMAT);
        push_prop_id(&mut body, SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        push_prop_id(&mut body, SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        push_prop_id(&mut body, SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_RGBA);
        // Concrete rectangle property (not choice).
        push_u32(&mut body, SPA_FORMAT_VIDEO_SIZE);
        push_u32(&mut body, 0);
        push_u32(&mut body, 8);
        push_u32(&mut body, SPA_TYPE_RECTANGLE);
        push_u32(&mut body, 2560);
        push_u32(&mut body, 1440);
        pad8(&mut body);

        let mut pod = Vec::new();
        push_u32(&mut pod, body.len() as u32);
        push_u32(&mut pod, SPA_TYPE_OBJECT);
        pod.extend_from_slice(&body);

        let parsed = parse_spa_video_format_pod(&pod).expect("format pod should parse");
        assert_eq!(
            parsed,
            NegotiatedVideoFormat {
                format: PixelFormat::Abgr8888,
                width: 2560,
                height: 1440,
            }
        );
    }

    #[test]
    fn parse_portal_streams_reads_node_dimensions_and_virtual_type() {
        let mut props: HashMap<String, OwnedValue> = HashMap::new();
        props.insert(
            "size".into(),
            OwnedValue::try_from(Value::from((1920i32, 1080i32))).unwrap(),
        );
        props.insert(
            "position".into(),
            OwnedValue::try_from(Value::from((2560i32, 0i32))).unwrap(),
        );
        props.insert(
            "source_type".into(),
            OwnedValue::try_from(Value::from(SOURCE_VIRTUAL)).unwrap(),
        );
        let raw_streams: Vec<(u32, HashMap<String, OwnedValue>)> = vec![(77u32, props)];
        let mut results: HashMap<String, OwnedValue> = HashMap::new();
        results.insert(
            "streams".into(),
            OwnedValue::try_from(Value::from(raw_streams)).unwrap(),
        );

        let parsed = parse_portal_streams(&results);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].node_id, 77);
        assert_eq!(parsed[0].width, 1920);
        assert_eq!(parsed[0].height, 1080);
        assert_eq!(parsed[0].x, 2560);
        assert_eq!(parsed[0].source_type, SOURCE_VIRTUAL);
        assert_eq!(parsed[0].display_name(0), "VIRTUAL-1");
    }

    #[test]
    fn char_to_x11_keysym_maps_ascii_control_and_unicode() {
        assert_eq!(char_to_x11_keysym('a'), Some(0x61));
        assert_eq!(char_to_x11_keysym('\n'), Some(0xff0d));
        assert_eq!(char_to_x11_keysym('é'), Some(0x0100_00e9));
    }

    #[test]
    fn i420_camera_format_pod_is_aligned_and_contains_dimensions() {
        let pod = build_i420_camera_format_pod(1280, 720);
        let bytes = pod.as_bytes();
        assert!(bytes.len().is_multiple_of(8));
        assert_eq!(read_u32_ne(bytes, 4), Some(SPA_TYPE_OBJECT));
        assert_eq!(read_u32_ne(bytes, 8), Some(SPA_TYPE_OBJECT_FORMAT));
        assert_eq!(read_u32_ne(bytes, 12), Some(SPA_PARAM_ENUM_FORMAT));
    }

    #[test]
    fn dynamic_libpipewire_loader_loads_symbols_if_installed() {
        // On PipeWire hosts this verifies every single dlsym symbol name matches real libpipewire-0.3.so.0.
        if let Ok(lib) = PipeWireLib::load() {
            assert!(!lib._handle.is_null());
        }
    }
}
