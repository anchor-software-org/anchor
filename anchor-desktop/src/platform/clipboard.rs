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
use anchor_sdk::{PeerConnectionState, clipboard as sdk_clipboard};
use anchor_wl_clipboard::{ClipboardEvent, ClipboardWatcherBuilder, ClipboardWriter, MimeType};
use sha2::{Digest, Sha256};
use tokio::runtime::Handle as TokioHandle;

/// How long the clipboard must stay the same after a burst of changes.
const SETTLE: Duration = Duration::from_millis(120);
const MAX_TEXT_BYTES: usize = 512 * 1024;

static FILE_OFFER: RwLock<Option<std::sync::Arc<tempfile::NamedTempFile>>> = RwLock::new(None);

pub fn file_offer() -> Option<std::sync::Arc<tempfile::NamedTempFile>> {
    FILE_OFFER.read().ok()?.clone()
}

static AUTO_SEND_ENABLED: AtomicBool = AtomicBool::new(true);
static LOCAL_WRITER: OnceLock<Result<ClipboardWriter, String>> = OnceLock::new();
static LAST_LOCAL_TEXT: OnceLock<RwLock<Option<String>>> = OnceLock::new();
static LAST_LOCAL_PNG: OnceLock<RwLock<Option<Vec<u8>>>> = OnceLock::new();

fn last_local_cache() -> &'static RwLock<Option<String>> {
    LAST_LOCAL_TEXT.get_or_init(|| RwLock::new(None))
}

fn last_local_png_cache() -> &'static RwLock<Option<Vec<u8>>> {
    LAST_LOCAL_PNG.get_or_init(|| RwLock::new(None))
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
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

// The native zwlr writer dispatches pending events without reading the socket,
// leaving Sway's paste pipe open indefinitely. Use the ext backend directly
// on Wayland so the source services Send requests until selection changes.
fn write_selection(data: &[u8], png: bool) -> Result<(), String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        use wl_clipboard_rs::copy::{MimeType, Options, Source};
        let mime = if png { MimeType::Specific("image/png".into()) } else { MimeType::Text };
        return Options::new().copy(Source::Bytes(data.into()), mime).map_err(|e| e.to_string());
    }
    let writer = local_writer()?;
    if png {
        writer.set_image_png(data)
    } else {
        writer.set_text(std::str::from_utf8(data).map_err(|e| e.to_string())?)
    }.map_err(|e| e.to_string())
}

/// Write UTF-8 text into the local desktop clipboard.
pub fn set_local_clipboard(text: &str) -> Result<(), String> {
    write_selection(text.as_bytes(), false)?;
    if let Ok(mut guard) = last_local_cache().write() {
        *guard = Some(text.to_string());
    }
    if let Ok(mut guard) = last_local_png_cache().write() {
        *guard = None;
    }
    Ok(())
}

/// Write PNG image bytes into the local desktop clipboard.
pub fn set_local_clipboard_png(png: &[u8]) -> Result<(), String> {
    sdk_clipboard::validate_png(png).map_err(|e| format!("clipboard PNG rejected: {e}"))?;
    write_selection(png, true)?;
    if let Ok(mut guard) = last_local_png_cache().write() {
        *guard = Some(png.to_vec());
    }
    if let Ok(mut guard) = last_local_cache().write() {
        *guard = None;
    }
    Ok(())
}

/// Read the latest UTF-8 text observed from the local desktop clipboard.
pub fn get_local_clipboard() -> Option<String> {
    last_local_cache().read().ok()?.clone()
}

/// Read the latest PNG image bytes observed from the local desktop clipboard.
pub fn get_local_clipboard_png() -> Option<Vec<u8>> {
    last_local_png_cache().read().ok()?.clone()
}

enum PendingLocal {
    Text(String),
    Png(Vec<u8>),
}

/// Some apps set the clipboard several times for one copy. The first is sent at once
/// and then only the last, once the clipboard has settled.
struct Burst<T> {
    last: Option<T>,
    deadline: Option<Instant>,
}

impl<T> Default for Burst<T> {
    fn default() -> Self {
        Self { last: None, deadline: None }
    }
}

impl<T> Burst<T> {
    /// Returns what to send now, if this is the first change.
    fn changed(&mut self, content: T, now: Instant) -> Option<T> {
        let first = self.deadline.is_none_or(|deadline| now >= deadline);
        self.deadline = Some(now + SETTLE);
        if first {
            self.last = None;
            return Some(content);
        }
        self.last = Some(content);
        None
    }

    /// Ends the burst. Returns what to send now, if there was more than one change.
    fn settle(&mut self) -> Option<T> {
        self.deadline = None;
        self.last.take()
    }
}

/// Spawn both directions of the native clipboard bridge:
/// 1. Remote peer -> local `anchor_wl_clipboard::ClipboardWriter` (text + `image/png`)
/// 2. Local `anchor_wl_clipboard::ClipboardWatcher` -> `core.clipboard.on_local_copy` / `publish_local_png`
pub fn spawn_bridge(core: AnchorCore, rt: TokioHandle) {
    // 1. Incoming peer clipboard -> local desktop clipboard.
    {
        let mut rx = core.clipboard.watch();
        let system = core.system.clone();
        rt.spawn(async move {
            let mut last_written_text: Option<String> = None;
            let mut last_written_png_hash: Option<[u8; 32]> = None;
            while rx.changed().await.is_ok() {
                let (incoming_text, incoming_png, incoming_png_hash) = {
                    let s = rx.borrow();
                    (
                        s.last_applied_text.clone(),
                        s.last_applied_png.clone(),
                        s.last_applied_png_hash,
                    )
                };
                if let Some(text) = incoming_text
                    && last_written_text.as_deref() != Some(text.as_str())
                {
                    last_written_text = Some(text.clone());
                    let res =
                        tokio::task::spawn_blocking(move || set_local_clipboard(&text)).await;
                    if let Ok(Err(err)) = res {
                        system.push_log(format!("clipboard write failed: {err}"));
                    }
                }
                if let (Some(png), Some(png_hash)) = (incoming_png, incoming_png_hash)
                    && last_written_png_hash != Some(png_hash)
                {
                    last_written_png_hash = Some(png_hash);
                    let res =
                        tokio::task::spawn_blocking(move || set_local_clipboard_png(&png)).await;
                    if let Ok(Err(err)) = res {
                        system.push_log(format!("clipboard PNG write failed: {err}"));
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
                    "image/png".into(),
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

            let mut last_forwarded_text: Option<String> = None;
            let mut last_forwarded_png_hash: Option<[u8; 32]> = None;
            let mut burst = Burst::default();
            let mut forward = |local| match local {
                PendingLocal::Text(text) => {
                    forward_if_changed(&core, &rt, &mut last_forwarded_text, text);
                }
                PendingLocal::Png(png) => {
                    forward_png_if_changed(&core, &rt, &mut last_forwarded_png_hash, png);
                }
            };

            loop {
                let event = match burst.deadline {
                    Some(deadline) => {
                        let left = deadline.saturating_duration_since(Instant::now());
                        match watcher.rx.recv_timeout(left) {
                            Ok(ev) => ev,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                if let Some(last) = burst.settle() {
                                    forward(last);
                                }
                                continue;
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    None => match watcher.rx.recv() {
                        Ok(ev) => ev,
                        Err(_) => break,
                    },
                };

                match event {
                    ClipboardEvent::Changed(content) => match content.mime_type {
                        MimeType::TextPlain | MimeType::TextPlainUtf8 => {
                            *FILE_OFFER.write().unwrap() = None;
                            if content.data.len() > MAX_TEXT_BYTES {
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
                            if let Ok(mut guard) = last_local_png_cache().write() {
                                *guard = None;
                            }
                            if let Some(first) = burst.changed(PendingLocal::Text(text), Instant::now()) {
                                forward(first);
                            }
                        }
                        MimeType::ImagePng => {
                            *FILE_OFFER.write().unwrap() = None;
                            if content.data.len() > sdk_clipboard::MAX_PNG_BYTES && content.data.starts_with(&sdk_clipboard::PNG_MAGIC) {
                                burst = Burst::default();
                                *last_local_cache().write().unwrap() = None;
                                *last_local_png_cache().write().unwrap() = None;
                                let staged = tempfile::Builder::new().prefix("clipboard-").suffix(".png").tempfile()
                                    .and_then(|mut file| {
                                        std::io::Write::write_all(&mut file, &content.data)?;
                                        Ok(std::sync::Arc::new(file))
                                    });
                                let message = if staged.is_ok() {
                                    "Image exceeds 64 MiB. Open Anchor → Clipboard to send it as a file."
                                } else {
                                    "Could not stage clipboard image. Send the original from Files."
                                };
                                *FILE_OFFER.write().unwrap() = staged.ok();
                                core.system.push_log(message);
                                let _ = notify_rust::Notification::new().summary("Anchor").body(message).show();
                                continue;
                            }
                            if sdk_clipboard::validate_png(&content.data).is_err() {
                                continue;
                            }
                            if let Ok(mut guard) = last_local_png_cache().write() {
                                *guard = Some(content.data.clone());
                            }
                            if let Ok(mut guard) = last_local_cache().write() {
                                *guard = None;
                            }
                            if let Some(first) = burst.changed(PendingLocal::Png(content.data), Instant::now()) {
                                forward(first);
                            }
                        }
                        MimeType::Custom(_) => {}
                    },
                    ClipboardEvent::Cleared => {
                        *FILE_OFFER.write().unwrap() = None;
                        burst = Burst::default();
                        if let Ok(mut guard) = last_local_cache().write() {
                            *guard = None;
                        }
                        if let Ok(mut guard) = last_local_png_cache().write() {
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

fn forward_png_if_changed(
    core: &AnchorCore,
    rt: &TokioHandle,
    last_forwarded_hash: &mut Option<[u8; 32]>,
    png: Vec<u8>,
) {
    if !is_auto_send_enabled() {
        return;
    }
    let hash = sha256_bytes(&png);
    if *last_forwarded_hash == Some(hash) {
        return;
    }
    // Skip echoing back a PNG we just applied from a remote peer.
    if core.clipboard.state().last_applied_png_hash == Some(hash) {
        *last_forwarded_hash = Some(hash);
        return;
    }
    *last_forwarded_hash = Some(hash);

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
    let len = png.len();
    rt.spawn(async move {
        if let Ok(true) = clipboard.publish_local_png(png, &targets).await {
            system.push_log(format!(
                "clipboard PNG ({len} B) auto-sent to {count} connected device(s)"
            ));
        }
    });
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Feeds in copies, given as the pause before each, as the watcher thread does.
    /// Returns what was sent, and how long after it was copied.
    fn sent(pauses: &[u64]) -> Vec<(usize, Duration)> {
        let mut now = Instant::now();
        let (mut burst, mut copied, mut sent) = (Burst::default(), Vec::new(), Vec::new());
        for (n, pause) in pauses.iter().enumerate() {
            let next = now + Duration::from_millis(*pause);
            if let Some(deadline) = burst.deadline.filter(|deadline| *deadline <= next) {
                sent.extend(burst.settle().map(|n: usize| (n, deadline - copied[n])));
            }
            now = next;
            copied.push(now);
            sent.extend(burst.changed(n, now).map(|n| (n, Duration::ZERO)));
        }
        sent.extend(burst.settle().map(|n| (n, SETTLE)));
        sent
    }

    #[test]
    fn a_single_copy_is_sent_at_once() {
        assert_eq!(sent(&[0, 500, 121]), [0, 1, 2].map(|n| (n, Duration::ZERO)));
    }

    #[test]
    fn a_burst_sends_its_first_and_last_copy() {
        assert_eq!(sent(&[0, 10, 10, 10]), [(0, Duration::ZERO), (3, SETTLE)]);
    }

    proptest! {
        #[test]
        fn the_last_copy_is_always_sent(pauses in prop::collection::vec(0u64..300, 1..30)) {
            let sent = sent(&pauses);
            prop_assert_eq!(sent.last().unwrap().0, pauses.len() - 1);
            prop_assert!(sent.windows(2).all(|pair| pair[0].0 < pair[1].0), "in order, once each");
            prop_assert!(sent.iter().all(|(_, wait)| *wait <= SETTLE));
        }
    }
}
