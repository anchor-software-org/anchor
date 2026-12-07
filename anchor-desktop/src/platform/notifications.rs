//! Bidirectional Linux desktop notifications bridge:
//!
//! 1. **Phone → Desktop:** pops real Linux desktop notifications via `notify-rust`
//!    (tagged with `appname("Anchor")` and the source app's PNG icon).
//! 2. **Desktop → Phone:** monitors `org.freedesktop.Notifications.Notify` on the
//!    D-Bus session bus via `dbus-monitor`, skips Anchor's own popups (loop-free),
//!    and forwards desktop notifications to connected peers over `org.anchor.notifications@1`.

use std::{
    fs,
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

use anchor_core::AnchorCore;
use anchor_sdk::PeerConnectionState;
use tokio::runtime::Handle as TokioHandle;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDesktopNotification {
    pub app_name: String,
    pub summary: String,
    pub body: String,
}

/// Incremental state machine for parsing `dbus-monitor --session` output of
/// `org.freedesktop.Notifications.Notify(string app_name, uint32 replaces_id,
/// string app_icon, string summary, string body, ...)`.
#[derive(Default)]
pub struct DbusNotifyParser {
    in_notify: bool,
    string_idx: usize,
    app_name: String,
    summary: String,
}

impl DbusNotifyParser {
    pub fn feed_line(&mut self, line: &str) -> Option<ParsedDesktopNotification> {
        let trimmed = line.trim();
        if trimmed.starts_with("method call") && trimmed.contains("member=Notify") {
            self.in_notify = true;
            self.string_idx = 0;
            self.app_name.clear();
            self.summary.clear();
            return None;
        }
        if !self.in_notify {
            return None;
        }
        if trimmed.starts_with("method ") || trimmed.starts_with("signal ") {
            self.in_notify = false;
            return None;
        }
        if let Some(val) = extract_dbus_string(trimmed) {
            match self.string_idx {
                0 => self.app_name = val,
                1 => {} // app_icon
                2 => self.summary = val,
                3 => {
                    self.in_notify = false;
                    let app = std::mem::take(&mut self.app_name);
                    let summary = std::mem::take(&mut self.summary);
                    if app.eq_ignore_ascii_case("anchor") || (summary.is_empty() && val.is_empty())
                    {
                        return None;
                    }
                    return Some(ParsedDesktopNotification {
                        app_name: if app.is_empty() { "Desktop".into() } else { app },
                        summary,
                        body: val,
                    });
                }
                _ => self.in_notify = false,
            }
            self.string_idx += 1;
        }
        None
    }
}

fn extract_dbus_string(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("string \"")?;
    let inner = rest.strip_suffix('"')?;
    Some(inner.replace("\\\"", "\"").replace("\\n", "\n"))
}

pub fn spawn(core: AnchorCore, rt: TokioHandle) {
    // 1. Phone -> Desktop (`notify-rust`, tagged appname("Anchor") so monitor skips it).
    {
        let mut notif_rx = core.notifications.watch();
        let icon_dir = std::env::temp_dir().join("anchor-notif-icons");
        let _ = fs::create_dir_all(&icon_dir);
        rt.spawn(async move {
            let mut last_seen_id = 0u64;
            while notif_rx.changed().await.is_ok() {
                let latest = notif_rx.borrow().first().cloned();
                if let Some(item) = latest
                    && item.id > last_seen_id
                {
                    last_seen_id = item.id;
                    let summary = if item.app_name.is_empty() {
                        item.title.clone()
                    } else if item.title.is_empty() {
                        item.app_name.clone()
                    } else {
                        format!("{} — {}", item.app_name, item.title)
                    };
                    let mut n = notify_rust::Notification::new();
                    n.appname("Anchor").summary(&summary).body(&item.body);
                    if !item.app_icon_png.is_empty() {
                        let safe_id: String = item
                            .app_id
                            .chars()
                            .map(|c| {
                                if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
                                    c
                                } else {
                                    '_'
                                }
                            })
                            .collect();
                        let icon_path = icon_dir.join(format!("{safe_id}.png"));
                        if fs::write(&icon_path, &item.app_icon_png).is_ok() {
                            n.icon(&icon_path.to_string_lossy());
                        }
                    }
                    let _ = n.show();
                }
            }
        });
    }

    // 2. Desktop -> Phone (`dbus-monitor` watching org.freedesktop.Notifications.Notify).
    thread::Builder::new()
        .name("anchor-notif-monitor".into())
        .spawn(move || {
            loop {
                let child = Command::new("dbus-monitor")
                    .args([
                        "--session",
                        "interface='org.freedesktop.Notifications',member='Notify'",
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn();

                let Ok(mut child) = child else {
                    core.system.push_log(
                        "desktop notification monitor unavailable (dbus-monitor not found)",
                    );
                    return;
                };

                if let Some(stdout) = child.stdout.take() {
                    let mut parser = DbusNotifyParser::default();
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        if let Some(notif) = parser.feed_line(&line) {
                            let targets: Vec<_> = core
                                .peers
                                .peers()
                                .into_iter()
                                .filter(|p| {
                                    matches!(p.connection, PeerConnectionState::Connected { .. })
                                })
                                .map(|p| p.id)
                                .collect();
                            if targets.is_empty() {
                                continue;
                            }
                            let handle = core.notifications.clone();
                            let sys = core.system.clone();
                            rt.spawn(async move {
                                for peer in targets {
                                    let _ = handle
                                        .send_posted(
                                            peer,
                                            &notif.app_name,
                                            &notif.summary,
                                            &notif.body,
                                        )
                                        .await;
                                }
                                sys.push_log(format!(
                                    "forwarded desktop notification ({}: {})",
                                    notif.app_name, notif.summary
                                ));
                            });
                        }
                    }
                }
                let _ = child.wait();
                thread::sleep(Duration::from_secs(2));
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_notify_and_skips_anchor_self_echo() {
        let mut parser = DbusNotifyParser::default();
        let sample = [
            "method call time=1.0 sender=:1.42 -> destination=org.freedesktop.Notifications serial=9 path=/org/freedesktop/Notifications; interface=org.freedesktop.Notifications; member=Notify",
            "   string \"Slack\"",
            "   uint32 0",
            "   string \"slack\"",
            "   string \"Build passed\"",
            "   string \"All tests green\"",
        ];
        let mut parsed = None;
        for line in sample {
            if let Some(n) = parser.feed_line(line) {
                parsed = Some(n);
            }
        }
        assert_eq!(
            parsed,
            Some(ParsedDesktopNotification {
                app_name: "Slack".into(),
                summary: "Build passed".into(),
                body: "All tests green".into(),
            })
        );

        // Anchor's own popups must be skipped to prevent notification loops.
        let self_sample = [
            "method call time=2.0 sender=:1.99 -> destination=org.freedesktop.Notifications serial=10 path=/org/freedesktop/Notifications; interface=org.freedesktop.Notifications; member=Notify",
            "   string \"Anchor\"",
            "   uint32 0",
            "   string \"/tmp/icon.png\"",
            "   string \"Signal — Alex\"",
            "   string \"Hey!\"",
        ];
        let mut self_parsed = None;
        for line in self_sample {
            if let Some(n) = parser.feed_line(line) {
                self_parsed = Some(n);
            }
        }
        assert_eq!(self_parsed, None);
    }
}
