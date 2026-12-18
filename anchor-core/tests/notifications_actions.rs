//! 3-peer real-QUIC integration tests for `org.anchor.notifications@1`:
//! 1. Actions + inline reply metadata + loop-free OTP auto-copy.
//! 2. Isolated routing of `invoke_action` & `reply_to_notification` strictly to
//!    the source peer (3rd peer receives nothing), plus `ActionResult` feedback
//!    and reply-size bounds.
//! 3. Upsert in-place by `(source_peer, remote_id)`.
//! 4. Bidirectional remote dismissal (`dismiss_remote` & incoming `NotificationDismissed`).

use std::time::Duration;

use anchor_core::{
    AnchorCore, CoreConfig, EnvironmentCapabilities, MAX_NOTIFICATION_ACTIONS,
    MAX_REPLY_TEXT_BYTES, VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerEvent, PeerId, SHA256_BYTES, SessionEvent, SessionIdentity, TrustedPeer, clipboard,
    notifications, v2,
};
use rcgen::generate_simple_self_signed;

struct TestPeer {
    id: PeerId,
    fp: [u8; SHA256_BYTES],
    name: String,
    core: AnchorCore,
    _dir: tempfile::TempDir,
}

impl TestPeer {
    fn start(byte: u8, name: &str, device_kind: v2::DeviceKind) -> Self {
        let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
        let identity =
            EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
        let fp = identity.certificate_fingerprint().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let core = AnchorCore::start(CoreConfig {
            endpoint: EndpointConfig {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                identity,
                session_identity: SessionIdentity {
                    node_id: [byte; NODE_ID_BYTES],
                    display_name: name.into(),
                    device_kind: device_kind as i32,
                    endpoints: vec![v2::EndpointAdvertisement {
                        endpoint_id: notifications::ENDPOINT_ID.into(),
                        capabilities: vec![
                            notifications::advertisement(),
                            clipboard::advertisement(),
                        ],
                    }],
                },
            },
            shared_folder: dir.path().to_path_buf(),
            environment: EnvironmentCapabilities::default(),
            output_backend: Box::new(VirtualOutputBackend::default()),
        })
        .unwrap();
        Self {
            id: PeerId([byte; NODE_ID_BYTES]),
            fp,
            name: name.into(),
            core,
            _dir: dir,
        }
    }
}

async fn pair_and_connect(a: &TestPeer, b: &TestPeer) {
    a.core
        .peers
        .add_trusted_peer(TrustedPeer {
            id: b.id,
            display_name: b.name.clone(),
            device_kind: v2::DeviceKind::Desktop as i32,
            certificate_fingerprint: b.fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    a.core
        .peers
        .record_address(
            b.id,
            PeerEndpoint::Udp(b.core.peers.local_addr()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();

    b.core
        .peers
        .add_trusted_peer(TrustedPeer {
            id: a.id,
            display_name: a.name.clone(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: a.fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    b.core
        .peers
        .record_address(
            a.id,
            PeerEndpoint::Udp(a.core.peers.local_addr()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();

    a.core.peers.connect(b.id).await.expect("connect A -> B");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let a_ok = a
            .core
            .peers
            .peer(b.id)
            .is_some_and(|p| matches!(p.connection, PeerConnectionState::Connected { .. }));
        let b_ok = b
            .core
            .peers
            .peer(a.id)
            .is_some_and(|p| matches!(p.connection, PeerConnectionState::Connected { .. }));
        if a_ok && b_ok {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("peers {} and {} did not reach Connected state", a.name, b.name);
}

async fn wait_for<F>(timeout: Duration, mut pred: F)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if pred() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("condition not met within {timeout:?}");
}

#[tokio::test]
async fn three_peer_actions_replies_otp_upsert_and_remote_dismiss() {
    let desktop = TestPeer::start(0xD1, "Desktop", v2::DeviceKind::Desktop);
    let phone_a = TestPeer::start(0xA1, "Phone-A", v2::DeviceKind::Phone);
    let phone_c = TestPeer::start(0xC1, "Phone-C", v2::DeviceKind::Phone);

    pair_and_connect(&phone_a, &desktop).await;
    pair_and_connect(&phone_c, &desktop).await;

    // Subscribe to raw session events on Phone-A and Phone-C before traffic starts.
    let mut phone_a_events = phone_a.core.peers.subscribe();
    let mut phone_c_events = phone_c.core.peers.subscribe();

    let phone_a_records = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<(String, Vec<u8>)>::new()));
    let phone_c_records = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::<(String, Vec<u8>)>::new()));

    {
        let sink = phone_a_records.clone();
        tokio::spawn(async move {
            while let Ok(ev) = phone_a_events.recv().await {
                if let PeerEvent::SessionEvent {
                    event: SessionEvent::CapabilityRecord { type_url, payload, .. },
                    ..
                } = ev
                {
                    sink.lock().await.push((type_url, payload));
                }
            }
        });
    }
    {
        let sink = phone_c_records.clone();
        tokio::spawn(async move {
            while let Ok(ev) = phone_c_events.recv().await {
                if let PeerEvent::SessionEvent {
                    event: SessionEvent::CapabilityRecord { type_url, payload, .. },
                    ..
                } = ev
                {
                    sink.lock().await.push((type_url, payload));
                }
            }
        });
    }

    // 1. Phone-A posts a notification with 10 actions (should clamp to 8),
    //    inline reply metadata, and a verification code in the body.
    desktop
        .core
        .system
        .update_settings(|s| s.otp_auto_copy = true);

    let mut actions = vec![
        notifications::NotificationAction {
            action_id: "act-reply".into(),
            label: "Reply".into(),
            supports_reply: true,
            reply_placeholder: "Message Alice…".into(),
        },
        notifications::NotificationAction {
            action_id: "act-read".into(),
            label: "Mark read".into(),
            supports_reply: false,
            reply_placeholder: String::new(),
        },
    ];
    for idx in 2..10 {
        actions.push(notifications::NotificationAction {
            action_id: format!("act-{idx}"),
            label: format!("Extra {idx}"),
            supports_reply: false,
            reply_placeholder: String::new(),
        });
    }

    phone_a
        .core
        .notifications
        .send_posted_full(
            desktop.id,
            notifications::NotificationPosted {
                notification_id: "sbn:signal:42".into(),
                application_id: "org.thoughtcrime.securesms".into(),
                application_name: "Signal".into(),
                title: "Alice".into(),
                body: "Your verification code is 482910".into(),
                posted_at_unix_ms: 1_700_000_000_000,
                actions,
                app_icon_png: vec![],
                otp_code: String::new(),
                dismissible: true,
            },
        )
        .await
        .expect("phone_a send_posted_full");

    wait_for(Duration::from_secs(3), || {
        !desktop.core.notifications.list(Some(phone_a.id)).is_empty()
            && desktop.core.clipboard.state().last_applied_text.as_deref() == Some("482910")
    })
    .await;

    let items = desktop.core.notifications.list(Some(phone_a.id));
    assert_eq!(items.len(), 1);
    let item = &items[0];
    let local_id = item.id;
    assert_eq!(item.remote_id, "sbn:signal:42");
    assert_eq!(item.source_peer, phone_a.id);
    assert_eq!(item.actions.len(), MAX_NOTIFICATION_ACTIONS);
    assert!(item.actions[0].supports_reply);
    assert_eq!(item.actions[0].reply_placeholder, "Message Alice…");
    assert_eq!(item.otp_code.as_deref(), Some("482910"));

    // Verify OTP auto-copy is loop-free: outbound clipboard count is 0 and
    // simulated OS clipboard echo via `on_local_copy` is suppressed.
    assert_eq!(desktop.core.clipboard.state().outbound_sent_count, 0);
    let echoed = desktop
        .core
        .clipboard
        .on_local_copy("482910", &[phone_a.id, phone_c.id])
        .await
        .unwrap();
    assert!(!echoed, "OTP auto-copy must not echo back to peers");
    assert_eq!(desktop.core.clipboard.state().outbound_sent_count, 0);

    // 2. Enforce reply size bound (> 4096 bytes rejected locally).
    let oversized = "x".repeat(MAX_REPLY_TEXT_BYTES + 1);
    assert!(
        desktop
            .core
            .notifications
            .reply_to_notification(local_id, "act-reply", oversized)
            .await
            .is_err()
    );

    // 3. Invoke action + inline reply from Desktop: must route ONLY to Phone-A.
    desktop
        .core
        .notifications
        .invoke_action(local_id, "act-read")
        .await
        .expect("invoke_action");
    desktop
        .core
        .notifications
        .reply_to_notification(local_id, "act-reply", "On my way!")
        .await
        .expect("reply_to_notification");

    wait_for(Duration::from_secs(3), || {
        phone_a_records
            .try_lock()
            .is_ok_and(|recs| recs.len() >= 2)
    })
    .await;

    {
        let recs = phone_a_records.lock().await;
        let invoke_payload = recs
            .iter()
            .find(|(t, _)| t == notifications::INVOKE_ACTION_TYPE_URL)
            .map(|(_, p)| notifications::decode_invoke_action(p).unwrap())
            .expect("Phone-A should receive NotificationInvokeAction");
        assert_eq!(invoke_payload.notification_id, "sbn:signal:42");
        assert_eq!(invoke_payload.action_id, "act-read");

        let reply_payload = recs
            .iter()
            .find(|(t, _)| t == notifications::REPLY_TYPE_URL)
            .map(|(_, p)| notifications::decode_reply(p).unwrap())
            .expect("Phone-A should receive NotificationReply");
        assert_eq!(reply_payload.notification_id, "sbn:signal:42");
        assert_eq!(reply_payload.action_id, "act-reply");
        assert_eq!(reply_payload.reply_text, "On my way!");
    }

    // Give any stray packets time to arrive at Phone-C, then assert strict isolation.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        phone_c_records.lock().await.is_empty(),
        "Phone-C must not receive any notification or clipboard records intended for Phone-A"
    );

    // 4. Phone-A reports an action error -> Desktop surfaces `last_action_error`.
    phone_a
        .core
        .notifications
        .send_action_result(
            desktop.id,
            notifications::NotificationActionResult {
                notification_id: "sbn:signal:42".into(),
                action_id: "act-reply".into(),
                ok: false,
                error: "expired".into(),
            },
        )
        .await
        .expect("send_action_result");

    wait_for(Duration::from_secs(3), || {
        desktop
            .core
            .notifications
            .list(Some(phone_a.id))
            .first()
            .and_then(|n| n.last_action_error.as_deref())
            == Some("expired")
    })
    .await;

    // 5. Upsert by (source_peer, remote_id): updating "sbn:signal:42" replaces in place.
    phone_a
        .core
        .notifications
        .send_posted_full(
            desktop.id,
            notifications::NotificationPosted {
                notification_id: "sbn:signal:42".into(),
                application_id: "org.thoughtcrime.securesms".into(),
                application_name: "Signal".into(),
                title: "Alice".into(),
                body: "Updated message body".into(),
                posted_at_unix_ms: 1_700_000_005_000,
                actions: vec![],
                app_icon_png: vec![],
                otp_code: String::new(),
                dismissible: true,
            },
        )
        .await
        .expect("upsert send_posted_full");

    wait_for(Duration::from_secs(3), || {
        let list = desktop.core.notifications.list(Some(phone_a.id));
        list.len() == 1 && list[0].body == "Updated message body"
    })
    .await;

    let updated = &desktop.core.notifications.list(Some(phone_a.id))[0];
    assert_eq!(updated.id, local_id, "upsert must preserve local_id in place");
    assert_eq!(updated.last_action_error, None);

    // 6. Desktop dismisses remotely -> removed on Desktop, Phone-A receives Dismissed, Phone-C receives nothing.
    desktop
        .core
        .notifications
        .dismiss_remote(local_id)
        .await
        .expect("dismiss_remote");
    assert!(desktop.core.notifications.list(Some(phone_a.id)).is_empty());

    wait_for(Duration::from_secs(3), || {
        phone_a_records
            .try_lock()
            .is_ok_and(|recs| recs.iter().any(|(t, _)| t == notifications::DISMISSED_TYPE_URL))
    })
    .await;

    {
        let recs = phone_a_records.lock().await;
        let dismissed = recs
            .iter()
            .find(|(t, _)| t == notifications::DISMISSED_TYPE_URL)
            .map(|(_, p)| notifications::decode_dismissed(p).unwrap())
            .unwrap();
        assert_eq!(dismissed.notification_id, "sbn:signal:42");
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(phone_c_records.lock().await.is_empty());

    // 7. Phone-A posts a second notification and then dismisses it from the phone side.
    phone_a
        .core
        .notifications
        .send_posted_full(
            desktop.id,
            notifications::NotificationPosted {
                notification_id: "sbn:mail:99".into(),
                application_id: "com.example.mail".into(),
                application_name: "Mail".into(),
                title: "Receipt".into(),
                body: "Thanks for your order".into(),
                posted_at_unix_ms: 1_700_000_010_000,
                actions: vec![],
                app_icon_png: vec![],
                otp_code: String::new(),
                dismissible: true,
            },
        )
        .await
        .unwrap();

    wait_for(Duration::from_secs(3), || {
        desktop.core.notifications.list(Some(phone_a.id)).len() == 1
    })
    .await;

    phone_a
        .core
        .notifications
        .send_dismissed(desktop.id, "sbn:mail:99")
        .await
        .unwrap();

    wait_for(Duration::from_secs(3), || {
        desktop.core.notifications.list(Some(phone_a.id)).is_empty()
    })
    .await;

    desktop.core.shutdown().await;
    phone_a.core.shutdown().await;
    phone_c.core.shutdown().await;
}
