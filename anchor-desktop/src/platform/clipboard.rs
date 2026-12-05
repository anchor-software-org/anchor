//! Wayland clipboard bridge (`wl-copy` / `wl-paste`) for `anchor_core::ClipboardHandle`.
//!
//! - Incoming clipboard values received from any peer are written to the local
//!   Wayland clipboard via `wl-copy`.
//! - Explicit desktop sends read the current Wayland clipboard via `wl-paste`.

use std::process::{Command, Stdio};

use anchor_core::ClipboardHandle;
use tokio::runtime::Handle as TokioHandle;

/// Write UTF-8 text into the local Wayland clipboard using `wl-copy`.
pub fn set_local_clipboard(text: &str) -> Result<(), String> {
    let status = Command::new("wl-copy")
        .arg("--")
        .arg(text)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("wl-copy failed: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("wl-copy exited with {status}"))
    }
}

/// Read the current UTF-8 text from the local Wayland clipboard using `wl-paste`.
pub fn get_local_clipboard() -> Option<String> {
    let out = Command::new("wl-paste")
        .args(["--no-newline"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok().filter(|s| !s.is_empty())
}

/// Spawn a background watcher that applies incoming peer clipboard updates to
/// the local Wayland clipboard once (never triggering an outbound rebroadcast).
pub fn spawn_incoming_bridge(clipboard: ClipboardHandle, rt: TokioHandle) {
    let mut rx = clipboard.watch();
    rt.spawn(async move {
        let mut last_written: Option<String> = None;
        while rx.changed().await.is_ok() {
            let incoming = rx.borrow().last_applied_text.clone();
            if let Some(text) = incoming
                && last_written.as_deref() != Some(text.as_str())
            {
                last_written = Some(text.clone());
                let _ = tokio::task::spawn_blocking(move || set_local_clipboard(&text)).await;
            }
        }
    });
}
