//! Native Linux clipboard bridge (`anchor-wl-clipboard`) for `anchor_core::ClipboardHandle`.
//!
//! Zero external CLI dependencies: `anchor-wl-clipboard` speaks Wayland
//! `zwlr_data_control_manager_v1` / `ext_data_control_manager_v1` directly and
//! falls back to X11/XWayland automatically (covering Sway, Hyprland, labwc,
//! KDE Plasma, GNOME via XWayland, and X11 sessions).

use std::{
    sync::{
        OnceLock, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anchor_core::{AnchorCore, CapabilityStatus};
use anchor_sdk::PeerConnectionState;
use anchor_wl_clipboard::{ClipboardEvent, ClipboardWatcherBuilder, ClipboardWriter, MimeType};
use tokio::runtime::Handle as TokioHandle;

const DEBOUNCE: Duration = Duration::from_millis(120);
const MAX_TEXT_BYTES: usize = 512 * 1024;

static AUTO_SEND_ENABLED: AtomicBool = AtomicBool::new(true);
static LOCAL_WRITER: OnceLock<Result<ClipboardWriter, String>> = OnceLock::new();
static LAST_LOCAL_TEXT: OnceLock<RwLock<Option<String>>> = OnceLock::new();

fn last_local_cache() -> &'static RwLock<Option<String>> {
    LAST_LOCAL_TEXT.get_or_init(|| RwLock::new(None))
}

fn local_writer() -> Result<&'static ClipboardWriter, String> {
    LOCAL_WRITER
        .get_or_init(|| ClipboardWriter::new().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

pub fn is_auto_send_enabled() -> bool {
    AUTO_SEND_ENABLED.load(Ordering::Relaxed)
}

pub fn set_auto_send_enabled(enabled: bool) {
    AUTO_SEND_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Write UTF-8 text into the local desktop clipboard via `anchor-wl-clipboard`.
pub fn set_local_clipboard(text: &str) -> Result<(), String> {
    let writer = local_writer()?;
    writer
        .set_text(text)
        .map_err(|e| format!("clipboard write failed: {e}"))?;
    if let Ok(mut guard) = last_local_cache().write() {
        *guard = Some(text.to_string());
    }
    Ok(())
}

/// Read the latest UTF-8 text observed from the local desktop clipboard.
pub fn get_local_clipboard() -> Option<String> {
    last_local_cache().read().ok()?.clone()
}

/// Spawn both directions of the native clipboard bridge:
/// 1. Remote peer -> local `anchor_wl_clipboard::ClipboardWriter`
/// 2. Local `anchor_wl_clipboard::ClipboardWatcher` -> `core.clipboard.on_local_copy(...)`
pub fn spawn_bridge(core: AnchorCore, rt: TokioHandle) {
    // 1. Incoming peer clipboard -> local desktop clipboard.
    {
        let mut rx = core.clipboard.watch();
        let system = core.system.clone();
        rt.spawn(async move {
            let mut last_written: Option<String> = None;
            while rx.changed().await.is_ok() {
                let incoming = rx.borrow().last_applied_text.clone();
                if let Some(text) = incoming
                    && last_written.as_deref() != Some(text.as_str())
                {
                    last_written = Some(text.clone());
                    let res =
                        tokio::task::spawn_blocking(move || set_local_clipboard(&text)).await;
                    if let Ok(Err(err)) = res {
                        system.push_log(format!("clipboard write failed: {err}"));
                    }
                }
            }
        });
    }

    // 2. Local desktop clipboard watcher -> auto-send to connected peers.
    thread::Builder::new()
        .name("anchor-clipboard-watch".into())
        .spawn(move || {
            let watcher = match ClipboardWatcherBuilder::new()
                .mime_preferences(vec![
                    "text/plain;charset=utf-8".into(),
                    "text/plain".into(),
                ])
                .build()
            {
                Ok(w) => {
                    core.system
                        .push_log("clipboard: native watcher ready (anchor-wl-clipboard)");
                    w
                }
                Err(err) => {
                    let msg = err.to_string();
                    core.system
                        .push_log(format!("clipboard watcher unavailable: {msg}"));
                    if let Err(writer_err) = local_writer() {
                        core.system.update_environment(|env| {
                            env.clipboard = CapabilityStatus::unavailable(writer_err.clone());
                        });
                    }
                    return;
                }
            };

            let mut last_forwarded: Option<String> = None;
            let mut pending: Option<String> = None;
            let mut deadline: Option<Instant> = None;

            loop {
                let timeout = deadline.map(|d| d.saturating_duration_since(Instant::now()));
                let event = match timeout {
                    Some(dur) if dur.is_zero() => {
                        if let Some(text) = pending.take() {
                            forward_if_changed(&core, &rt, &mut last_forwarded, text);
                        }
                        deadline = None;
                        continue;
                    }
                    Some(dur) => match watcher.rx.recv_timeout(dur) {
                        Ok(ev) => ev,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    },
                    None => match watcher.rx.recv() {
                        Ok(ev) => ev,
                        Err(_) => break,
                    },
                };

                match event {
                    ClipboardEvent::Changed(content) => {
                        if content.data.len() > MAX_TEXT_BYTES {
                            continue;
                        }
                        let is_text = matches!(
                            content.mime_type,
                            MimeType::TextPlain | MimeType::TextPlainUtf8
                        );
                        if !is_text {
                            continue;
                        }
                        let Ok(text) = String::from_utf8(content.data) else {
                            continue;
                        };
                        if text.is_empty() {
                            continue;
                        }
                        if let Ok(mut guard) = last_local_cache().write() {
                            *guard = Some(text.clone());
                        }
                        pending = Some(text);
                        deadline = Some(Instant::now() + DEBOUNCE);
                    }
                    ClipboardEvent::Cleared => {
                        pending = None;
                        deadline = None;
                        if let Ok(mut guard) = last_local_cache().write() {
                            *guard = None;
                        }
                    }
                    ClipboardEvent::Error(err) => {
                        core.system
                            .push_log(format!("clipboard watcher stopped: {err}"));
                        break;
                    }
                }
            }
        })
        .ok();
}

fn forward_if_changed(
    core: &AnchorCore,
    rt: &TokioHandle,
    last_forwarded: &mut Option<String>,
    text: String,
) {
    if !is_auto_send_enabled() {
        return;
    }
    if last_forwarded.as_deref() == Some(text.as_str()) {
        return;
    }
    // Skip echoing back text we just applied from a remote peer.
    if core.clipboard.state().last_applied_text.as_deref() == Some(text.as_str()) {
        *last_forwarded = Some(text);
        return;
    }
    *last_forwarded = Some(text.clone());

    let targets: Vec<_> = core
        .peers
        .peers()
        .into_iter()
        .filter(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
        .map(|p| p.id)
        .collect();
    if targets.is_empty() {
        return;
    }

    let clipboard = core.clipboard.clone();
    let system = core.system.clone();
    let count = targets.len();
    rt.spawn(async move {
        if let Ok(true) = clipboard.on_local_copy(text, &targets).await {
            system.push_log(format!(
                "clipboard auto-sent to {count} connected device(s)"
            ));
        }
    });
}
