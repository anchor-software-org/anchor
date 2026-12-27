//! XDG Desktop Portal integration for GNOME, KDE Plasma, and other Wayland/X11
//! desktops using `ashpd` and `anchor-pipewire`.
//!
//! Provides:
//! - [`PortalSessionManager`]: shared `RemoteDesktop` + `ScreenCast` session with
//!   `0600`-protected `restore_token` persistence.
//! - [`PortalCaptureBackend`]: `CaptureBackend` over `ashpd` ScreenCast +
//!   `anchor_pipewire::PipeWireVideoStream`.
//! - [`PortalRemoteDesktopInput`]: `InputBackend` over `ashpd` RemoteDesktop.
//! - [`PortalOutputBackend`]: `OutputBackend` supporting Portal virtual monitors.
//! - [`open_path`]: file/directory opener via `ashpd::desktop::open_uri` with
//!   env-scrubbed `xdg-open` fallback.

use std::{
    collections::HashMap,
    env, fs,
    future::Future,
    io::Write,
    os::fd::IntoRawFd,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anchor_core::{OutputBackend, OutputId, OutputInfo as CoreOutputInfo};
use anchor_pipewire::{PipeWireVideoStream, PixelFormat as PwPixelFormat};
use ashpd::desktop::{
    PersistMode, Session,
    open_uri::{OpenDirectoryRequest, OpenFileRequest},
    remote_desktop::{DeviceType, KeyState, RemoteDesktop},
    screencast::{CursorMode, Screencast, SourceType, Stream},
};

use crate::anchorwayland::{
    capture_backend::{CaptureBackend, CapturedFrame, OutputInfo, PixelFormat},
    input::{
        InputBackend, OutputGeometry,
        wayland::{hid_usage_to_evdev, modifier_to_evdev, special_key_to_evdev},
    },
};

// Run `ashpd` (`async-io` / `zbus`) futures synchronously from dedicated OS
// threads (`anchor-wayland-input`, `anchor-stream-encoder`, `PortalOutputBackend`)
// without sharing a single-threaded Tokio runtime across threads.
fn block_on_portal<F: Future>(fut: F) -> F::Output {
    zbus::block_on(fut)
}

#[derive(Clone, Debug)]
pub struct PortalStreamInfo {
    pub node_id: u32,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub is_virtual: bool,
}

impl PortalStreamInfo {
    fn from_stream(s: &Stream) -> Self {
        let (w, h) = s.size().unwrap_or((1920, 1080));
        let (x, y) = s.position().unwrap_or((0, 0));
        Self {
            node_id: s.pipe_wire_node_id(),
            width: w.max(1) as u32,
            height: h.max(1) as u32,
            x,
            y,
            is_virtual: s.source_type() == Some(SourceType::Virtual),
        }
    }

    pub fn display_name(&self) -> String {
        if self.is_virtual {
            format!("VIRTUAL-{}", self.node_id)
        } else {
            format!("PORTAL-{}", self.node_id)
        }
    }

    pub fn to_core_output(&self) -> CoreOutputInfo {
        let name = self.display_name();
        CoreOutputInfo {
            id: OutputId(name.clone()),
            name,
            width: self.width,
            height: self.height,
            refresh_mhz: 60_000,
            is_virtual: self.is_virtual,
        }
    }
}

enum PortalSessionKind {
    RemoteDesktop {
        rd: RemoteDesktop<'static>,
        sc: Option<Screencast<'static>>,
        session: Session<'static, RemoteDesktop<'static>>,
    },
    ScreencastOnly {
        sc: Screencast<'static>,
        session: Session<'static, Screencast<'static>>,
    },
}

pub struct ActivePortalSession {
    kind: PortalSessionKind,
    pub streams: Vec<PortalStreamInfo>,
}

impl ActivePortalSession {
    /// Request a fresh PipeWire remote fd from `ScreenCast.OpenPipeWireRemote`.
    pub fn open_pipewire_fd(&self) -> Result<std::os::fd::RawFd, String> {
        block_on_portal(async {
            let fd = match &self.kind {
                PortalSessionKind::RemoteDesktop {
                    sc: Some(sc),
                    session,
                    ..
                } => sc.open_pipe_wire_remote(session).await,
                PortalSessionKind::ScreencastOnly { sc, session } => {
                    sc.open_pipe_wire_remote(session).await
                }
                PortalSessionKind::RemoteDesktop { sc: None, .. } => {
                    return Err("portal session has no ScreenCast proxy".into());
                }
            }
            .map_err(|e| format!("ScreenCast.OpenPipeWireRemote failed: {e}"))?;
            Ok(fd.into_raw_fd())
        })
    }

    fn remote_desktop(&self) -> Option<(&RemoteDesktop<'static>, &Session<'static, RemoteDesktop<'static>>)> {
        match &self.kind {
            PortalSessionKind::RemoteDesktop { rd, session, .. } => Some((rd, session)),
            PortalSessionKind::ScreencastOnly { .. } => None,
        }
    }
}

/// Coordinates a shared XDG Desktop Portal session across capture, remote input,
/// and virtual output creation so GNOME/KDE prompt once and reuse `restore_token`.
pub struct PortalSessionManager {
    enable_screencast: bool,
    enable_remote_desktop: bool,
    active: Mutex<Option<Arc<ActivePortalSession>>>,
    negotiate_lock: Mutex<()>,
    outputs_tx: tokio::sync::watch::Sender<Vec<CoreOutputInfo>>,
}

impl PortalSessionManager {
    pub fn new(enable_screencast: bool, enable_remote_desktop: bool) -> Arc<Self> {
        let (outputs_tx, _) = tokio::sync::watch::channel(Vec::new());
        Arc::new(Self {
            enable_screencast,
            enable_remote_desktop,
            active: Mutex::new(None),
            negotiate_lock: Mutex::new(()),
            outputs_tx,
        })
    }

    pub fn subscribe_outputs(&self) -> tokio::sync::watch::Receiver<Vec<CoreOutputInfo>> {
        self.outputs_tx.subscribe()
    }

    pub fn current_session(&self) -> Option<Arc<ActivePortalSession>> {
        self.active.lock().ok()?.clone()
    }

    pub fn reset_session(&self) {
        let prev = self.active.lock().ok().and_then(|mut g| g.take());
        self.outputs_tx.send_replace(Vec::new());
        if let Some(sess) = prev {
            block_on_portal(async move {
                match &sess.kind {
                    PortalSessionKind::RemoteDesktop { session, .. } => {
                        let _ = session.close().await;
                    }
                    PortalSessionKind::ScreencastOnly { session, .. } => {
                        let _ = session.close().await;
                    }
                }
            });
        }
    }

    pub fn ensure_session(&self, prefer_virtual: bool) -> Result<Arc<ActivePortalSession>, String> {
        let _neg_guard = self
            .negotiate_lock
            .lock()
            .map_err(|_| "portal negotiate mutex poisoned")?;

        {
            let guard = self.active.lock().map_err(|_| "portal mutex poisoned")?;
            if let Some(sess) = guard.as_ref()
                && (!prefer_virtual || sess.streams.iter().any(|s| s.is_virtual))
            {
                return Ok(sess.clone());
            }
        }

        let stored = load_restore_token();
        let sess = match self.negotiate(stored.as_deref(), prefer_virtual) {
            Ok(s) if self.enable_screencast && s.streams.is_empty() && stored.is_some() => {
                // Saved restore_token was from an input-only or revoked-display
                // grant (0 video streams); clear it and re-negotiate fresh.
                eprintln!("[anchor] portal restore_token granted 0 streams; clearing token and retrying fresh");
                clear_restore_token();
                self.negotiate(None, prefer_virtual)?
            }
            Ok(s) => s,
            Err(err) if is_cancelled(&err) => {
                eprintln!("[anchor] portal ensure_session cancelled: {err}");
                return Err(err);
            }
            Err(err) if stored.is_some() => {
                eprintln!("[anchor] portal ensure_session with restore_token failed ({err}); retrying fresh");
                clear_restore_token();
                match self.negotiate(None, prefer_virtual) {
                    Ok(s) => s,
                    Err(err2) => {
                        eprintln!("[anchor] portal ensure_session retry failed: {err2}");
                        return Err(err2);
                    }
                }
            }
            Err(err) => {
                eprintln!("[anchor] portal ensure_session failed: {err}");
                return Err(err);
            }
        };

        let core_outputs: Vec<CoreOutputInfo> =
            sess.streams.iter().map(PortalStreamInfo::to_core_output).collect();
        let arc = Arc::new(sess);
        if let Ok(mut guard) = self.active.lock() {
            *guard = Some(arc.clone());
        }
        self.outputs_tx.send_replace(core_outputs);
        Ok(arc)
    }

    fn negotiate(
        &self,
        restore_token: Option<&str>,
        prefer_virtual: bool,
    ) -> Result<ActivePortalSession, String> {
        block_on_portal(async {
            let source_types = if prefer_virtual {
                SourceType::Virtual | SourceType::Monitor
            } else {
                SourceType::Monitor.into()
            };

            if self.enable_remote_desktop {
                eprintln!("[anchor] portal: RemoteDesktop.CreateSession");
                let rd = RemoteDesktop::new()
                    .await
                    .map_err(|e| format!("RemoteDesktop portal unavailable: {e}"))?;
                let session = rd
                    .create_session()
                    .await
                    .map_err(|e| format!("RemoteDesktop.CreateSession failed: {e}"))?;

                eprintln!("[anchor] portal: RemoteDesktop.SelectDevices (has_token={})", restore_token.is_some());
                rd.select_devices(
                    &session,
                    DeviceType::Keyboard | DeviceType::Pointer,
                    restore_token,
                    PersistMode::ExplicitlyRevoked,
                )
                .await
                .and_then(|r| r.response())
                .map_err(|e| map_portal_err("RemoteDesktop.SelectDevices", e))?;

                let sc = if self.enable_screencast {
                    let sc = Screencast::new()
                        .await
                        .map_err(|e| format!("ScreenCast portal unavailable: {e}"))?;
                    eprintln!("[anchor] portal: ScreenCast.SelectSources (bits={})", source_types.bits());
                    // Combined RemoteDesktop+ScreenCast sessions persist via
                    // SelectDevices only; omit `persist_mode` and `restore_token`
                    // completely so xdg-desktop-portal does not reject the call
                    // with "Remote desktop sessions cannot persist".
                    select_sources_without_persist(&sc, &session, source_types.bits()).await?;
                    Some(sc)
                } else {
                    None
                };

                eprintln!("[anchor] portal: RemoteDesktop.Start (waiting for user approval)");
                let selected = rd
                    .start(&session, None)
                    .await
                    .and_then(|r| r.response())
                    .map_err(|e| map_portal_err("RemoteDesktop.Start", e))?;

                if let Some(tok) = selected.restore_token()
                    && !tok.is_empty()
                {
                    save_restore_token(tok);
                }

                let streams: Vec<PortalStreamInfo> = selected
                    .streams()
                    .map(|list| list.iter().map(PortalStreamInfo::from_stream).collect())
                    .unwrap_or_default();

                eprintln!(
                    "[anchor] portal RemoteDesktop.Start granted devices={:?}, streams={}",
                    selected.devices(),
                    streams.len()
                );

                Ok(ActivePortalSession {
                    kind: PortalSessionKind::RemoteDesktop { rd, sc, session },
                    streams,
                })
            } else {
                let sc = Screencast::new()
                    .await
                    .map_err(|e| format!("ScreenCast portal unavailable: {e}"))?;
                let session = sc
                    .create_session()
                    .await
                    .map_err(|e| format!("ScreenCast.CreateSession failed: {e}"))?;

                sc.select_sources(
                    &session,
                    CursorMode::Embedded,
                    source_types,
                    true,
                    restore_token,
                    PersistMode::ExplicitlyRevoked,
                )
                .await
                .and_then(|r| r.response())
                .map_err(|e| map_portal_err("ScreenCast.SelectSources", e))?;

                let started = sc
                    .start(&session, None)
                    .await
                    .and_then(|r| r.response())
                    .map_err(|e| map_portal_err("ScreenCast.Start", e))?;

                if let Some(tok) = started.restore_token()
                    && !tok.is_empty()
                {
                    save_restore_token(tok);
                }

                let streams = started
                    .streams()
                    .iter()
                    .map(PortalStreamInfo::from_stream)
                    .collect();

                Ok(ActivePortalSession {
                    kind: PortalSessionKind::ScreencastOnly { sc, session },
                    streams,
                })
            }
        })
    }
}

async fn select_sources_without_persist(
    sc: &Screencast<'_>,
    session: &Session<'_, RemoteDesktop<'_>>,
    source_types_bits: u32,
) -> Result<(), String> {
    use zbus::export::futures_core::Stream;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);
    let conn = sc.connection();
    let unique = conn
        .unique_name()
        .ok_or_else(|| "D-Bus connection missing unique name".to_string())?;
    let sender = unique.as_str().trim_start_matches(':').replace('.', "_");
    let token = format!("anchor_ss_{}", TOKEN_SEQ.fetch_add(1, Ordering::Relaxed));
    let expected_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");

    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request")
        .map_err(|e| e.to_string())?
        .member("Response")
        .map_err(|e| e.to_string())?
        .path(expected_path.as_str())
        .map_err(|e| e.to_string())?
        .build();
    let mut stream = zbus::MessageStream::for_match_rule(rule, conn, Some(8))
        .await
        .map_err(|e| format!("ScreenCast.SelectSources match rule failed: {e}"))?;

    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
    opts.insert("handle_token", Value::from(token.as_str()));
    opts.insert("types", Value::from(source_types_bits));
    opts.insert("multiple", Value::from(true));
    opts.insert("cursor_mode", Value::from(2u32)); // Embedded

    let reply = conn
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.ScreenCast"),
            "SelectSources",
            &(session, opts),
        )
        .await
        .map_err(|e| format!("ScreenCast.SelectSources failed: {e}"))?;
    let actual_path: OwnedObjectPath = reply
        .body()
        .deserialize()
        .map_err(|e| format!("ScreenCast.SelectSources invalid request path: {e}"))?;

    while let Some(msg) =
        std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx)).await
    {
        let msg = msg.map_err(|e| format!("ScreenCast.SelectSources stream error: {e}"))?;
        if msg.header().path().map(|p| p.as_str()) == Some(actual_path.as_str()) {
            let (code, _): (u32, HashMap<String, OwnedValue>) = msg
                .body()
                .deserialize()
                .map_err(|e| format!("ScreenCast.SelectSources bad Response: {e}"))?;
            return match code {
                0 => Ok(()),
                1 => Err("user cancelled desktop portal prompt (ScreenCast.SelectSources)".into()),
                other => Err(format!("ScreenCast.SelectSources failed with code {other}")),
            };
        }
    }
    Err("ScreenCast.SelectSources D-Bus stream closed before Response".into())
}

fn map_portal_err(op: &str, err: ashpd::Error) -> String {
    if matches!(err, ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) {
        format!("user cancelled desktop portal prompt ({op})")
    } else {
        format!("{op} failed: {err}")
    }
}

fn is_cancelled(err: &str) -> bool {
    err.contains("user cancelled")
}

fn restore_token_path() -> Option<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("anchor").join("portal_restore_token"))
}

fn load_restore_token() -> Option<String> {
    let raw = fs::read_to_string(restore_token_path()?).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn save_restore_token(token: &str) {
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

// ── PortalCaptureBackend ────────────────────────────────────────────────────

pub struct PortalCaptureBackend {
    manager: Arc<PortalSessionManager>,
    session: Option<Arc<ActivePortalSession>>,
    stream: Option<PipeWireVideoStream>,
    active_output_idx: Option<usize>,
}

impl PortalCaptureBackend {
    pub fn new(manager: Arc<PortalSessionManager>) -> Self {
        Self {
            manager,
            session: None,
            stream: None,
            active_output_idx: None,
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
            .ok_or_else(|| {
                format!(
                    "portal output index {output_index} out of range (have {} streams)",
                    sess.streams.len()
                )
            })?;
        let target_node_id = target.node_id;
        let fd = match sess.open_pipewire_fd() {
            Ok(fd) => fd,
            Err(err) => {
                // Cached portal session may have been closed externally; invalidate
                // and re-negotiate once using the saved restore_token.
                self.manager.reset_session();
                let fresh = self.manager.ensure_session(false)?;
                let fresh_target = fresh
                    .streams
                    .iter()
                    .find(|s| s.node_id == target_node_id)
                    .or_else(|| fresh.streams.get(output_index))
                    .ok_or_else(|| {
                        format!(
                            "portal reconnect did not include output index {output_index} (after {err})"
                        )
                    })?;
                let fd = fresh.open_pipewire_fd()?;
                let node_id = fresh_target.node_id;
                self.session = Some(fresh);
                self.stream = None;
                self.stream = Some(PipeWireVideoStream::connect_with_dmabuf(fd, node_id, false)?);
                self.active_output_idx = Some(output_index);
                return Ok(());
            }
        };
        self.stream = None;
        self.stream = Some(PipeWireVideoStream::connect_with_dmabuf(
            fd,
            target_node_id,
            false,
        )?);
        self.active_output_idx = Some(output_index);
        Ok(())
    }
}

fn map_pixel_format(fmt: PwPixelFormat) -> PixelFormat {
    match fmt {
        PwPixelFormat::Xrgb8888 => PixelFormat::Xrgb8888,
        PwPixelFormat::Argb8888 => PixelFormat::Argb8888,
        PwPixelFormat::Xbgr8888 => PixelFormat::Xbgr8888,
        PwPixelFormat::Abgr8888 => PixelFormat::Abgr8888,
    }
}

impl CaptureBackend for PortalCaptureBackend {
    fn init(&mut self) -> Result<(), String> {
        anchor_pipewire::ensure_loaded()?;
        let sess = self.manager.ensure_session(false)?;
        if sess.streams.is_empty() {
            return Err("XDG Desktop Portal ScreenCast granted no streams".into());
        }
        self.session = Some(sess);
        self.stream = None;
        self.active_output_idx = None;
        Ok(())
    }

    fn capture_frame(&mut self, output_index: usize) -> Result<CapturedFrame, String> {
        if self.active_output_idx != Some(output_index) || self.stream.is_none() {
            self.connect_output(output_index)?;
        }
        let frame = self
            .stream
            .as_mut()
            .ok_or_else(|| "PipeWire stream not connected".to_string())?
            .next_frame(Duration::from_millis(500))?;
        let pixels = match frame.data {
            anchor_pipewire::PipeWireFrameData::Pixels(p) => p,
            anchor_pipewire::PipeWireFrameData::DmaBuf(_) => {
                return Err("unexpected DMA-BUF frame on CPU-only PipeWire stream".into());
            }
        };
        Ok(CapturedFrame {
            dma_buf: None,
            pixels: Some(pixels),
            cpu_buffer: None,
            width: frame.width,
            height: frame.height,
            stride: frame.stride,
            format: map_pixel_format(frame.format),
            timestamp_us: 0,
        })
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
                name: st.display_name(),
                description: format!("Portal stream {}", st.node_id),
                width: st.width,
                height: st.height,
                refresh_rate_mhz: 60_000,
                x: st.x,
                y: st.y,
            })
            .collect()
    }

    fn refresh_outputs(&mut self) {
        if let Some(sess) = self.manager.current_session() {
            self.session = Some(sess);
        }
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
        self.active_output_idx = None;
    }
}

// ── PortalRemoteDesktopInput ────────────────────────────────────────────────

pub struct PortalRemoteDesktopInput {
    manager: Arc<PortalSessionManager>,
    stream_width: u32,
    stream_height: u32,
    stream_node_id: Option<u32>,
    outputs: Vec<OutputGeometry>,
}

impl PortalRemoteDesktopInput {
    pub fn new(manager: Arc<PortalSessionManager>) -> Result<Self, String> {
        Ok(Self {
            manager,
            stream_width: 1920,
            stream_height: 1080,
            stream_node_id: None,
            outputs: Vec::new(),
        })
    }

    fn active_session(&mut self) -> Option<Arc<ActivePortalSession>> {
        self.manager
            .current_session()
            .or_else(|| self.manager.ensure_session(false).ok())
    }

    fn handle_notify_res(&self, op: &str, res: Result<(), ashpd::Error>) {
        if let Err(err) = res {
            let msg = err.to_string();
            eprintln!("[anchor] portal {op} failed: {msg}");
            if msg.contains("Invalid session") || msg.contains("UnknownObject") {
                self.manager.reset_session();
            }
        }
    }

    fn send_evdev_key(&mut self, code: u32, pressed: bool) {
        let Some(sess) = self.active_session() else { return };
        let Some((rd, session)) = sess.remote_desktop() else { return };
        let state = if pressed { KeyState::Pressed } else { KeyState::Released };
        let res = block_on_portal(rd.notify_keyboard_keycode(session, code as i32, state));
        self.handle_notify_res("NotifyKeyboardKeycode", res);
    }

    fn send_keysym(&mut self, sym: i32, pressed: bool) {
        let Some(sess) = self.active_session() else { return };
        let Some((rd, session)) = sess.remote_desktop() else { return };
        let state = if pressed { KeyState::Pressed } else { KeyState::Released };
        let res = block_on_portal(rd.notify_keyboard_keysym(session, sym, state));
        self.handle_notify_res("NotifyKeyboardKeysym", res);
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
        true
    }

    fn set_stream_info(
        &mut self,
        output_name: &str,
        width: u32,
        height: u32,
        _output_x: Option<i32>,
        _output_y: Option<i32>,
    ) {
        if width > 0 && height > 0 {
            self.stream_width = width;
            self.stream_height = height;
        }
        if let Some(sess) = self.manager.current_session()
            && let Some(st) = sess.streams.iter().find(|s| s.display_name() == output_name)
        {
            self.stream_node_id = Some(st.node_id);
            self.stream_width = st.width;
            self.stream_height = st.height;
        }
    }

    fn set_output_layout(&mut self, outputs: &[OutputGeometry]) {
        self.outputs = outputs.to_vec();
    }

    fn pointer_motion(&mut self, _time: u32, dx: f64, dy: f64) {
        let Some(sess) = self.active_session() else { return };
        let Some((rd, session)) = sess.remote_desktop() else { return };
        let res = block_on_portal(rd.notify_pointer_motion(session, dx, dy));
        self.handle_notify_res("NotifyPointerMotion", res);
    }

    fn pointer_motion_absolute(&mut self, _time: u32, x_norm: f64, y_norm: f64) {
        let Some(node_id) = self.stream_node_id else {
            return;
        };
        let Some(sess) = self.active_session() else { return };
        let Some((rd, session)) = sess.remote_desktop() else { return };
        let Some(st) = sess.streams.iter().find(|s| s.node_id == node_id) else {
            return;
        };
        let x = x_norm.clamp(0.0, 1.0) * (st.width.max(1) as f64);
        let y = y_norm.clamp(0.0, 1.0) * (st.height.max(1) as f64);
        let res = block_on_portal(rd.notify_pointer_motion_absolute(session, st.node_id, x, y));
        self.handle_notify_res("NotifyPointerMotionAbsolute", res);
    }

    fn pointer_motion_absolute_targeted(
        &mut self,
        _time: u32,
        x_norm: f64,
        y_norm: f64,
        target_output_name: Option<&str>,
    ) {
        let Some(wanted) = target_output_name else {
            log::warn!("PortalInput: rejecting untargeted absolute pointer motion");
            return;
        };
        let Some(sess) = self.active_session() else { return };
        let Some((rd, session)) = sess.remote_desktop() else { return };
        let Some(st) = sess.streams.iter().find(|st| st.display_name() == wanted) else {
            log::warn!(
                "PortalInput: rejecting absolute pointer motion for unknown stream '{wanted}'"
            );
            return;
        };
        self.stream_node_id = Some(st.node_id);
        self.stream_width = st.width;
        self.stream_height = st.height;
        let x = x_norm.clamp(0.0, 1.0) * (st.width.max(1) as f64);
        let y = y_norm.clamp(0.0, 1.0) * (st.height.max(1) as f64);
        let res = block_on_portal(rd.notify_pointer_motion_absolute(session, st.node_id, x, y));
        self.handle_notify_res("NotifyPointerMotionAbsolute", res);
    }

    fn pointer_button(&mut self, _time: u32, button: u32, pressed: bool) {
        let Some(sess) = self.active_session() else { return };
        let Some((rd, session)) = sess.remote_desktop() else { return };
        let state = if pressed { KeyState::Pressed } else { KeyState::Released };
        let res = block_on_portal(rd.notify_pointer_button(session, button as i32, state));
        self.handle_notify_res("NotifyPointerButton", res);
    }

    fn pointer_axis(&mut self, _time: u32, horizontal: bool, value: f64) {
        let Some(sess) = self.active_session() else { return };
        let Some((rd, session)) = sess.remote_desktop() else { return };
        let (dx, dy) = if horizontal { (value, 0.0) } else { (0.0, value) };
        let _ = block_on_portal(rd.notify_pointer_axis(session, dx, dy, false));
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
        let Some(code) = special_key_to_evdev(key) else { return false };
        self.send_evdev_key(code, true);
        self.send_evdev_key(code, false);
        true
    }

    fn key_combo(&mut self, _time: u32, modifiers: &[String], key: &str) {
        let mod_codes: Vec<u32> = modifiers.iter().filter_map(|m| modifier_to_evdev(m)).collect();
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
        let Some(code) = hid_usage_to_evdev(hid_usage) else { return false };
        self.send_evdev_key(code, pressed);
        true
    }

    fn flush(&mut self) {}
}

fn char_to_x11_keysym(ch: char) -> Option<i32> {
    match ch {
        '\n' | '\r' => Some(0xff0d),
        '\t' => Some(0xff09),
        '\x08' => Some(0xff08),
        '\x1b' => Some(0xff1b),
        c if (0x20..=0x7e).contains(&(c as u32)) => Some(c as i32),
        c if (c as u32) >= 0xa0 => Some((0x0100_0000 | (c as u32)) as i32),
        _ => None,
    }
}

// ── PortalOutputBackend ─────────────────────────────────────────────────────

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
                .map(PortalStreamInfo::to_core_output)
                .collect();
        }
        if self.fallback_wayland {
            return crate::platform::capabilities::enumerate_wayland_outputs().unwrap_or_default();
        }
        Vec::new()
    }

    fn create_virtual_output(
        &self,
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
    ) -> Result<CoreOutputInfo, String> {
        let sess = self.manager.ensure_session(true)?;
        let stream = sess
            .streams
            .iter()
            .find(|s| s.is_virtual)
            .or_else(|| sess.streams.first())
            .ok_or_else(|| "desktop portal did not grant a virtual or physical output".to_string())?;
        let name = stream.display_name();
        Ok(CoreOutputInfo {
            id: OutputId(name.clone()),
            name,
            width: if stream.width > 0 { stream.width } else { width },
            height: if stream.height > 0 { stream.height } else { height },
            refresh_mhz: refresh_mhz.unwrap_or(60_000),
            is_virtual: stream.is_virtual,
        })
    }

    fn remove_virtual_output(&self, _id: &OutputId) -> Result<(), String> {
        self.manager.reset_session();
        Ok(())
    }
}

// ── OpenURI file / folder opener ────────────────────────────────────────────

/// Open a local file or reveal it in the desktop file manager via `ashpd`
/// (`org.freedesktop.portal.OpenURI`), falling back to env-scrubbed `xdg-open`.
pub fn open_path(path: &Path, reveal_directory: bool) {
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let portal_ok = block_on_portal(async {
            let file = fs::File::open(&path).ok()?;
            let res = if reveal_directory && path.is_file() {
                OpenDirectoryRequest::default().send(&file).await
            } else {
                OpenFileRequest::default().send_file(&file).await
            };
            match res.and_then(|r| r.response()) {
                Ok(()) | Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => {
                    Some(())
                }
                Err(_) => None,
            }
        })
        .is_some();

        if portal_ok {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn char_to_x11_keysym_maps_ascii_control_and_unicode() {
        assert_eq!(char_to_x11_keysym('a'), Some(0x61));
        assert_eq!(char_to_x11_keysym('\n'), Some(0xff0d));
        assert_eq!(char_to_x11_keysym('é'), Some(0x0100_00e9));
    }
}
