//! Bidirectional Linux desktop notifications bridge:
//!
//! 1. **Phone -> Desktop:** sends `org.freedesktop.Notifications.Notify` directly
//!    over a shared async `zbus::Connection::session()` (tagged with app name
//!    `"Anchor"`, app PNG icon, optional `anchor:copy_otp` action, and up to 3
//!    `anchor:act:<id>` action buttons). Tracks active `dbus_id -> ActiveDbusNotif`
//!    (bounded to 200 entries) and listens for `ActionInvoked` & `NotificationClosed`
//!    signals to copy OTPs, invoke remote actions, or dismiss notifications remotely.
//! 2. **Desktop -> Phone:** monitors `org.freedesktop.Notifications.Notify` on the
//!    D-Bus session bus natively via `zbus` (`org.freedesktop.DBus.Monitoring.BecomeMonitor`),
//!    skips Anchor's own popups (loop-free), and forwards desktop notifications to
//!    connected peers over `org.anchor.notifications@1`. Zero external CLI dependencies.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    sync::Arc,
    thread,
};

use anchor_core::{AnchorCore, NotificationItem, OperationId};
use anchor_sdk::{PeerConnectionState, PeerId};
use tokio::{runtime::Handle as TokioHandle, sync::Mutex};
use zbus::zvariant::{OwnedValue, Value};

const MAX_ACTIVE_DBUS_NOTIFS: usize = 200;
const MAX_DBUS_ACTIONS: usize = 3;
const DBUS_OTP_COPY_KEY: &str = "anchor:copy_otp";
const DBUS_ACTION_PREFIX: &str = "anchor:act:";
const DBUS_CLOSED_DISMISSED_BY_USER: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDesktopNotification {
    pub app_name: String,
    pub summary: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DbusActionKind {
    CopyOtp,
    InvokeAction(String),
}

#[derive(Clone, Debug)]
struct ActiveDbusNotif {
    local_id: u64,
    source_peer: PeerId,
    otp_code: Option<String>,
}

/// Bounded map from Freedesktop `dbus_id` to active notification metadata.
#[derive(Default)]
struct ActiveDbusTable {
    by_dbus_id: HashMap<u32, ActiveDbusNotif>,
    order: VecDeque<u32>,
}

impl ActiveDbusTable {
    fn insert(&mut self, dbus_id: u32, entry: ActiveDbusNotif) {
        if self.by_dbus_id.contains_key(&dbus_id) {
            self.by_dbus_id.insert(dbus_id, entry);
            return;
        }
        while self.by_dbus_id.len() >= MAX_ACTIVE_DBUS_NOTIFS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.by_dbus_id.remove(&oldest);
        }
        self.by_dbus_id.insert(dbus_id, entry);
        self.order.push_back(dbus_id);
    }

    fn get(&self, dbus_id: u32) -> Option<&ActiveDbusNotif> {
        self.by_dbus_id.get(&dbus_id)
    }

    fn remove(&mut self, dbus_id: u32) -> Option<ActiveDbusNotif> {
        let removed = self.by_dbus_id.remove(&dbus_id);
        if removed.is_some() {
            self.order.retain(|&id| id != dbus_id);
        }
        removed
    }

    fn dbus_id_for_local(&self, local_id: u64) -> Option<u32> {
        self.by_dbus_id
            .iter()
            .find(|(_, v)| v.local_id == local_id)
            .map(|(&dbus_id, _)| dbus_id)
    }
}

/// Build the alternating `[key, label, ...]` action array for
/// `org.freedesktop.Notifications.Notify`:
/// - `anchor:copy_otp` -> `"Copy <code>"` when `item.otp_code` is present
/// - up to 3 `anchor:act:<id>` -> `<label>` entries for non-reply actions.
pub fn build_dbus_actions(item: &NotificationItem) -> Vec<String> {
    let mut actions = Vec::new();
    if let Some(code) = item.otp_code.as_deref()
        && !code.is_empty()
    {
        actions.push(DBUS_OTP_COPY_KEY.to_string());
        actions.push(format!("Copy {code}"));
    }
    for act in item
        .actions
        .iter()
        .filter(|a| !a.supports_reply && !a.id.is_empty() && !a.label.is_empty())
        .take(MAX_DBUS_ACTIONS)
    {
        actions.push(format!("{DBUS_ACTION_PREFIX}{}", act.id));
        actions.push(act.label.clone());
    }
    actions
}

/// Parse an `ActionInvoked` action key emitted by `org.freedesktop.Notifications`.
pub fn parse_dbus_action_key(key: &str) -> Option<DbusActionKind> {
    if key == DBUS_OTP_COPY_KEY {
        Some(DbusActionKind::CopyOtp)
    } else if let Some(action_id) = key.strip_prefix(DBUS_ACTION_PREFIX) {
        if action_id.is_empty() {
            None
        } else {
            Some(DbusActionKind::InvokeAction(action_id.to_string()))
        }
    } else {
        None
    }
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

pub fn spawn(core: AnchorCore, rt: TokioHandle) {
    // 1. Phone -> Desktop: shared async zbus session connection for Notify + ActionInvoked + NotificationClosed.
    {
        let core_clone = core.clone();
        let rt_clone = rt.clone();
        rt.spawn(async move {
            let conn = match zbus::Connection::session().await {
                Ok(c) => c,
                Err(err) => {
                    core_clone.system.push_log(format!(
                        "desktop notification bridge unavailable (session D-Bus: {err})"
                    ));
                    return;
                }
            };

            let active = Arc::new(Mutex::new(ActiveDbusTable::default()));

            // 1a. Listen for ActionInvoked & NotificationClosed signals.
            {
                let sig_conn = conn.clone();
                let sig_active = active.clone();
                let sig_core = core_clone.clone();
                rt_clone.spawn(async move {
                    use zbus::export::futures_core::Stream;

                    let Ok(rule) = zbus::MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .interface("org.freedesktop.Notifications")
                        .map(|b| b.path("/org/freedesktop/Notifications"))
                    else {
                        return;
                    };
                    let Ok(rule) = rule else { return };
                    let Ok(mut stream) =
                        zbus::MessageStream::for_match_rule(rule.build(), &sig_conn, Some(64))
                            .await
                    else {
                        return;
                    };

                    let mut copy_op_seq = 1u64;
                    while let Some(msg) =
                        std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx))
                            .await
                    {
                        let Ok(msg) = msg else { continue };
                        let member = msg.header().member().map(|m| m.as_str().to_string());
                        match member.as_deref() {
                            Some("ActionInvoked") => {
                                let Ok((dbus_id, action_key)) =
                                    msg.body().deserialize::<(u32, String)>()
                                else {
                                    continue;
                                };
                                let entry = sig_active.lock().await.get(dbus_id).cloned();
                                let Some(entry) = entry else { continue };
                                match parse_dbus_action_key(&action_key) {
                                    Some(DbusActionKind::CopyOtp) => {
                                        if let Some(code) = entry.otp_code {
                                            let _ =
                                                crate::platform::clipboard::set_local_clipboard(
                                                    &code,
                                                );
                                            let op = OperationId(copy_op_seq | (3u64 << 61));
                                            copy_op_seq = copy_op_seq.wrapping_add(1);
                                            let _ = sig_core
                                                .clipboard
                                                .receive_from_peer(entry.source_peer, op, code)
                                                .await;
                                        }
                                    }
                                    Some(DbusActionKind::InvokeAction(action_id)) => {
                                        let _ = sig_core
                                            .notifications
                                            .invoke_action(entry.local_id, action_id)
                                            .await;
                                    }
                                    None => {}
                                }
                            }
                            Some("NotificationClosed") => {
                                let Ok((dbus_id, reason)) =
                                    msg.body().deserialize::<(u32, u32)>()
                                else {
                                    continue;
                                };
                                let removed = sig_active.lock().await.remove(dbus_id);
                                if let Some(entry) = removed
                                    && reason == DBUS_CLOSED_DISMISSED_BY_USER
                                {
                                    let _ = sig_core
                                        .notifications
                                        .dismiss_remote(entry.local_id)
                                        .await;
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }

            // 1b. Watch core.notifications and emit/replace D-Bus notifications.
            let mut notif_rx = core_clone.notifications.watch();
            let icon_dir = std::env::temp_dir().join("anchor-notif-icons");
            let _ = fs::create_dir_all(&icon_dir);
            let mut seen_fingerprints: HashMap<u64, (String, String, Option<String>, usize)> =
                HashMap::new();

            while notif_rx.changed().await.is_ok() {
                let items = notif_rx.borrow().clone();
                let current_ids: HashSet<u64> = items.iter().map(|n| n.id).collect();
                seen_fingerprints.retain(|id, _| current_ids.contains(id));

                // Post new or updated notifications (newest first -> process oldest new first).
                let mut to_post: Vec<NotificationItem> = Vec::new();
                for item in &items {
                    let fp = (
                        item.title.clone(),
                        item.body.clone(),
                        item.otp_code.clone(),
                        item.actions.len(),
                    );
                    if seen_fingerprints.get(&item.id) != Some(&fp) {
                        seen_fingerprints.insert(item.id, fp);
                        to_post.push(item.clone());
                    }
                }
                to_post.reverse();

                for item in to_post {
                    let summary = if item.app_name.is_empty() {
                        item.title.clone()
                    } else if item.title.is_empty() {
                        item.app_name.clone()
                    } else {
                        format!("{} — {}", item.app_name, item.title)
                    };

                    let mut app_icon = String::new();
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
                            app_icon = icon_path.to_string_lossy().into_owned();
                        }
                    }

                    let replaces_id = active
                        .lock()
                        .await
                        .dbus_id_for_local(item.id)
                        .unwrap_or(0);
                    let actions = build_dbus_actions(&item);
                    let hints: HashMap<&str, Value<'_>> = HashMap::new();

                    if let Ok(reply) = conn
                        .call_method(
                            Some("org.freedesktop.Notifications"),
                            "/org/freedesktop/Notifications",
                            Some("org.freedesktop.Notifications"),
                            "Notify",
                            &(
                                "Anchor",
                                replaces_id,
                                app_icon.as_str(),
                                summary.as_str(),
                                item.body.as_str(),
                                actions,
                                hints,
                                -1i32,
                            ),
                        )
                        .await
                        && let Ok(dbus_id) = reply.body().deserialize::<u32>()
                    {
                        active.lock().await.insert(
                            dbus_id,
                            ActiveDbusNotif {
                                local_id: item.id,
                                source_peer: item.source_peer,
                                otp_code: item.otp_code,
                            },
                        );
                    }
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
    use anchor_core::NotificationActionItem;

    fn sample_item() -> NotificationItem {
        NotificationItem {
            id: 7,
            remote_id: "sbn:1".into(),
            source_peer: PeerId([0xAA; 32]),
            app_id: "org.example.chat".into(),
            app_name: "Chat".into(),
            title: "Alice".into(),
            body: "Your verification code is 482910".into(),
            timestamp_ms: 100,
            app_icon_png: vec![],
            actions: vec![
                NotificationActionItem {
                    id: "reply".into(),
                    label: "Reply".into(),
                    supports_reply: true,
                    reply_placeholder: "Message…".into(),
                },
                NotificationActionItem {
                    id: "a1".into(),
                    label: "Mark read".into(),
                    supports_reply: false,
                    reply_placeholder: String::new(),
                },
                NotificationActionItem {
                    id: "a2".into(),
                    label: "Archive".into(),
                    supports_reply: false,
                    reply_placeholder: String::new(),
                },
                NotificationActionItem {
                    id: "a3".into(),
                    label: "Mute".into(),
                    supports_reply: false,
                    reply_placeholder: String::new(),
                },
                NotificationActionItem {
                    id: "a4".into(),
                    label: "Overflow".into(),
                    supports_reply: false,
                    reply_placeholder: String::new(),
                },
            ],
            otp_code: Some("482910".into()),
            last_action_error: None,
        }
    }

    #[test]
    fn build_dbus_actions_includes_otp_and_caps_non_reply_actions_at_three() {
        let item = sample_item();
        let actions = build_dbus_actions(&item);
        assert_eq!(
            actions,
            vec![
                "anchor:copy_otp",
                "Copy 482910",
                "anchor:act:a1",
                "Mark read",
                "anchor:act:a2",
                "Archive",
                "anchor:act:a3",
                "Mute",
            ]
        );
    }

    #[test]
    fn parse_dbus_action_key_distinguishes_otp_actions_and_unknown() {
        assert_eq!(
            parse_dbus_action_key("anchor:copy_otp"),
            Some(DbusActionKind::CopyOtp)
        );
        assert_eq!(
            parse_dbus_action_key("anchor:act:mark-read"),
            Some(DbusActionKind::InvokeAction("mark-read".into()))
        );
        assert_eq!(parse_dbus_action_key("anchor:act:"), None);
        assert_eq!(parse_dbus_action_key("default"), None);
    }

    #[test]
    fn active_dbus_table_enforces_200_entry_bound() {
        let mut table = ActiveDbusTable::default();
        for id in 1..=250u32 {
            table.insert(
                id,
                ActiveDbusNotif {
                    local_id: id as u64,
                    source_peer: PeerId([0x11; 32]),
                    otp_code: None,
                },
            );
        }
        assert_eq!(table.by_dbus_id.len(), MAX_ACTIVE_DBUS_NOTIFS);
        assert!(table.get(1).is_none());
        assert!(table.get(50).is_none());
        assert!(table.get(51).is_some());
        assert!(table.get(250).is_some());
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
