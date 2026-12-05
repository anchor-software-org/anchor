//! Wayland clipboard bridge (`wl-copy` / `wl-paste`) for `anchor_core::ClipboardHandle`.
//!
//! Zero `Arc<Mutex<_>>` here: loop prevention lives inside `ClipboardHandle::on_local_copy`,
//! which already owns `last_applied_text` and outbound history.

use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use anchor_core::AnchorCore;
use anchor_sdk::PeerConnectionState;
use tokio::runtime::Handle as TokioHandle;

static AUTO_SEND_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn is_auto_send_enabled() -> bool {
    AUTO_SEND_ENABLED.load(Ordering::Relaxed)
}

pub fn set_auto_send_enabled(enabled: bool) {
    AUTO_SEND_ENABLED.store(enabled, Ordering::Relaxed);
}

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

/// Spawn both directions of the Wayland clipboard bridge:
/// 1. Remote peer -> local `wl-copy`
/// 2. Local `wl-paste --watch` -> `core.clipboard.on_local_copy(...)`
pub fn spawn_bridge(core: AnchorCore, rt: TokioHandle) {
    // 1. Incoming peer clipboard -> local Wayland clipboard (`wl-copy`).
    {
        let mut rx = core.clipboard.watch();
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

    // 2. Local Wayland clipboard watcher (`wl-paste --watch`) -> auto-send to connected peers.
    thread::Builder::new()
        .name("anchor-clipboard-watch".into())
        .spawn(move || {
            let mut last_seen: Option<String> = get_local_clipboard();
            loop {
                let child = Command::new("wl-paste")
                    .args(["--type", "text", "--watch", "echo", "CHANGED"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn();

                let Ok(mut child) = child else {
                    thread::sleep(Duration::from_millis(750));
                    forward_if_changed(&core, &rt, &mut last_seen);
                    continue;
                };

                if let Some(stdout) = child.stdout.take() {
                    for line in BufReader::new(stdout).lines() {
                        if line.is_err() {
                            break;
                        }
                        forward_if_changed(&core, &rt, &mut last_seen);
                    }
                }
                let _ = child.wait();
                thread::sleep(Duration::from_secs(1));
            }
        })
        .ok();
}

fn forward_if_changed(core: &AnchorCore, rt: &TokioHandle, last_seen: &mut Option<String>) {
    if !is_auto_send_enabled() {
        return;
    }
    let Some(text) = get_local_clipboard() else {
        return;
    };
    if last_seen.as_deref() == Some(text.as_str()) {
        return;
    }
    *last_seen = Some(text.clone());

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
