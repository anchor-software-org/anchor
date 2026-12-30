//! Bidirectional Linux desktop notifications bridge:
//!
//! 1. **Phone -> Desktop:** pops real Linux desktop notifications via `notify-rust`
//!    (tagged with `appname("Anchor")` and the source app's PNG icon).
//! 2. **Desktop -> Phone:** monitors `org.freedesktop.Notifications.Notify` on the
//!    D-Bus session bus natively via `zbus` (`org.freedesktop.DBus.Monitoring.BecomeMonitor`),
//!    skips Anchor's own popups (loop-free), and forwards desktop notifications to
//!    connected peers over `org.anchor.notifications@1`. Zero external CLI dependencies.

use std::{collections::HashMap, fs, thread};

use anchor_core::{AnchorCore, NotificationItem};
use anchor_sdk::PeerConnectionState;
use tokio::runtime::Handle as TokioHandle;
use zbus::zvariant::OwnedValue;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDesktopNotification {
    pub app_name: String,
    pub summary: String,
    pub body: String,
}

/// Normalize a decoded `org.freedesktop.Notifications.Notify` payload, skipping
/// Anchor's own notifications (loop prevention) and empty notifications.
pub fn filter_desktop_notification(
    app_name: String,
    summary: String,
    body: String,
) -> Option<ParsedDesktopNotification> {
    if app_name.eq_ignore_ascii_case("anchor") || (summary.is_empty() && body.is_empty()) {
        return None;
    }
    Some(ParsedDesktopNotification {
        app_name: if app_name.is_empty() {
            "Desktop".into()
        } else {
            app_name
        },
        summary,
        body,
    })
}

/// Full `org.freedesktop.Notifications.Notify` D-Bus method_call body tuple:
/// `(app_name, replaces_id, app_icon, summary, body, actions, hints, expire_timeout)`.
type NotifyArgs = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    HashMap<String, OwnedValue>,
    i32,
);

/// Decode an intercepted `org.freedesktop.Notifications.Notify` D-Bus message.
pub fn parse_notify_message(msg: &zbus::Message) -> Option<ParsedDesktopNotification> {
    let header = msg.header();
    if header.member().map(|m| m.as_str()) != Some("Notify") {
        return None;
    }
    let (app_name, _replaces_id, _app_icon, summary, body, _actions, _hints, _timeout) =
        msg.body().deserialize::<NotifyArgs>().ok()?;
    filter_desktop_notification(app_name, summary, body)
}

/// Notifications newer than `last_seen_id`, oldest first. `list` is newest first.
/// Several can arrive before the watcher wakes up, so the newest one isn't enough.
fn arrived_since(list: &[NotificationItem], last_seen_id: u64) -> Vec<NotificationItem> {
    let mut items: Vec<_> = list
        .iter()
        .filter(|item| item.id > last_seen_id)
        .cloned()
        .collect();
    items.reverse();
    items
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
                let items = arrived_since(&notif_rx.borrow_and_update(), last_seen_id);
                for item in items {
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

    // 2. Desktop -> Phone: native zbus BecomeMonitor watching org.freedesktop.Notifications.Notify.
    thread::Builder::new()
        .name("anchor-notif-monitor".into())
        .spawn(move || {
            let conn = match zbus::blocking::Connection::session() {
                Ok(c) => c,
                Err(err) => {
                    core.system.push_log(format!(
                        "desktop notification monitor unavailable (session D-Bus: {err})"
                    ));
                    return;
                }
            };

            let rules: Vec<&str> =
                vec!["type='method_call',interface='org.freedesktop.Notifications',member='Notify'"];
            if let Err(err) = conn.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus.Monitoring"),
                "BecomeMonitor",
                &(rules, 0u32),
            ) {
                core.system.push_log(format!(
                    "desktop notification monitor unavailable (BecomeMonitor: {err})"
                ));
                return;
            }

            for msg in zbus::blocking::MessageIterator::from(&conn) {
                let Ok(msg) = msg else { break };
                let Some(notif) = parse_notify_message(&msg) else {
                    continue;
                };
                let targets: Vec<_> = core
                    .peers
                    .peers()
                    .into_iter()
                    .filter(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
                    .map(|p| p.id)
                    .collect();
                if targets.is_empty() {
                    continue;
                }
                let handle = core.notifications.clone();
                let system = core.system.clone();
                let app = notif.app_name;
                let summary = notif.summary;
                let body = notif.body;
                rt.spawn(async move {
                    let mut sent = 0usize;
                    for peer in targets {
                        if handle.send_posted(peer, &app, &summary, &body).await.is_ok() {
                            sent += 1;
                        }
                    }
                    if sent > 0 {
                        system.push_log(format!(
                            "forwarded desktop notification ({app}: {summary}) to {sent} device(s)"
                        ));
                    }
                });
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(ids: &[u64]) -> Vec<NotificationItem> {
        ids.iter()
            .map(|&id| NotificationItem {
                id,
                source_peer: anchor_sdk::PeerId([1; 32]),
                app_id: "app".into(),
                app_name: "App".into(),
                title: format!("n{id}"),
                body: String::new(),
                timestamp_ms: 0,
                app_icon_png: Vec::new(),
            })
            .collect()
    }

    fn arrived_ids(newest_first: &[u64], last_seen_id: u64) -> Vec<u64> {
        arrived_since(&list(newest_first), last_seen_id)
            .iter()
            .map(|item| item.id)
            .collect()
    }

    #[test]
    fn every_notification_that_arrived_together_is_shown_in_order() {
        assert_eq!(arrived_ids(&[5, 4, 3, 2, 1], 2), [3, 4, 5]);
    }

    #[test]
    fn dismissing_or_clearing_shows_nothing_again() {
        assert!(arrived_ids(&[5, 3, 1], 5).is_empty());
        assert!(arrived_ids(&[], 5).is_empty());
        assert_eq!(arrived_ids(&[6], 5), [6]);
    }

    #[test]
    fn filter_desktop_notification_skips_anchor_and_empty() {
        assert_eq!(
            filter_desktop_notification("Anchor".into(), "Hello".into(), "World".into()),
            None
        );
        assert_eq!(
            filter_desktop_notification("anchor".into(), "Hello".into(), "".into()),
            None
        );
        assert_eq!(
            filter_desktop_notification("Signal".into(), "".into(), "".into()),
            None
        );
    }

    #[test]
    fn filter_desktop_notification_defaults_empty_app_name() {
        assert_eq!(
            filter_desktop_notification("".into(), "Build done".into(), "All green".into()),
            Some(ParsedDesktopNotification {
                app_name: "Desktop".into(),
                summary: "Build done".into(),
                body: "All green".into(),
            })
        );
    }

    #[test]
    fn parse_notify_message_decodes_full_8_arg_dbus_notify_call() {
        let hints: HashMap<String, zbus::zvariant::Value<'_>> = HashMap::new();
        let actions: Vec<&str> = Vec::new();
        let msg = zbus::Message::method_call("/org/freedesktop/Notifications", "Notify")
            .unwrap()
            .interface("org.freedesktop.Notifications")
            .unwrap()
            .build(&(
                "Signal",
                0u32,
                "signal-desktop",
                "Alice",
                "Hey there",
                actions,
                hints,
                5000i32,
            ))
            .unwrap();

        assert_eq!(
            parse_notify_message(&msg),
            Some(ParsedDesktopNotification {
                app_name: "Signal".into(),
                summary: "Alice".into(),
                body: "Hey there".into(),
            })
        );
    }
}
