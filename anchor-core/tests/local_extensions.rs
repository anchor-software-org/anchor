//! End-to-end mTLS QUIC integration tests for the local out-of-process
//! extension host (`ExtensionsHandle`) and `org.anchor.ui@1`.

use std::{fs, os::unix::fs::PermissionsExt, sync::Arc, time::Duration};

use anchor_core::{
    AnchorCore, CapabilityRegistry, EnvironmentCapabilities, NoopBluetoothBackend,
    VirtualOutputBackend, open_peer_capability,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, PeerEndpoint, PeerEvent, PeerId, PeersHandle,
    SessionEvent, SessionIdentity, TrustedPeer, ui, v2,
};

// Minimal valid 1x1 PNG (67 bytes) for testing custom extension icon loading.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

fn make_identity(byte: u8) -> (EndpointIdentity, [u8; 32], [u8; 32]) {
    let cert = rcgen::generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let id = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fp = id.certificate_fingerprint().unwrap();
    (id, [byte; 32], fp)
}

#[tokio::test]
async fn local_extension_runs_over_stdio_and_streams_ui_over_mtls_quic() {
    let tmp = tempfile::tempdir().unwrap();
    let ext_root = tmp.path().join("extensions");
    let lamp_dir = ext_root.join("ble-lamp");
    fs::create_dir_all(&lamp_dir).unwrap();
    fs::write(lamp_dir.join("icon.png"), TINY_PNG).unwrap();

    // Small self-contained POSIX sh script acting as a mock BLE Desk Lamp extension.
    let script_path = lamp_dir.join("run.sh");
    fs::write(
        &script_path,
        r#"#!/bin/sh
emit_ui() {
  printf '{"type":"ui","tree":{"type":"card","title":"Desk Lamp","children":[{"type":"toggle","id":"power","label":"Power","checked":%s},{"type":"slider","id":"brightness","label":"Brightness","min":0,"max":100,"value":%s,"unit":"%%"},{"type":"button","id":"crash","label":"Crash","tone":"danger"}]}}\n' "$1" "$2"
}
POWER="true"
BRIGHT="80"
emit_ui "$POWER" "$BRIGHT"
while IFS= read -r line; do
  case "$line" in
    *'"action_id":"power"'*'"toggle":false'*)
      POWER="false"
      emit_ui "$POWER" "$BRIGHT"
      ;;
    *'"action_id":"power"'*'"toggle":true'*)
      POWER="true"
      emit_ui "$POWER" "$BRIGHT"
      ;;
    *'"action_id":"brightness"'*)
      BRIGHT="42"
      emit_ui "$POWER" "$BRIGHT"
      ;;
    *'"action_id":"crash"'*)
      echo "simulated BLE dongle failure" >&2
      exit 1
      ;;
  esac
done
"#,
    )
    .unwrap();
    let mut perms = fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script_path, perms).unwrap();

    fs::write(
        lamp_dir.join("manifest.json"),
        serde_json::json!({
            "id": "com.example.blelight",
            "name": "Desk Lamp",
            "description": "Mock Bluetooth LE lamp",
            "icon": "icon.png",
            "exec": ["./run.sh"],
        })
        .to_string(),
    )
    .unwrap();

    let (desk_id, desk_node, desk_fp) = make_identity(0x11);
    let (phone_id, phone_node, phone_fp) = make_identity(0x22);

    let desk_peers = PeersHandle::start(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity: desk_id,
        session_identity: SessionIdentity {
            node_id: desk_node,
            display_name: "test-desktop".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            endpoints: vec![ui::endpoint_advertisement()],
        },
    })
    .unwrap();
    let desk_addr = desk_peers.local_addr();

    let core = AnchorCore::from_peers_with_extensions(
        desk_peers.clone(),
        tmp.path().to_path_buf(),
        EnvironmentCapabilities::default(),
        Box::new(VirtualOutputBackend::default()),
        Arc::new(NoopBluetoothBackend),
        CapabilityRegistry::new(),
        ext_root.clone(),
        tmp.path().join("enabled_extensions.json"),
    );

    // 1. Extension is discovered, has custom PNG icon, and is DISABLED by default.
    let mut ext_rx = core.extensions.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if !ext_rx.borrow().extensions.is_empty() {
                break;
            }
            ext_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("extension should be discovered");

    {
        let st = ext_rx.borrow();
        assert_eq!(st.extensions.len(), 1);
        let rec = &st.extensions[0];
        assert_eq!(rec.id, "com.example.blelight");
        assert!(!rec.enabled, "extensions must require explicit user opt-in");
        assert_eq!(rec.status, ui::ExtensionStatus::Stopped);
        assert_eq!(rec.icon_png, TINY_PNG);
        assert!(rec.ui_tree.is_none());
    }

    // 2. User enables the extension -> child spawns and emits initial UiTree.
    core.extensions.set_enabled("com.example.blelight", true);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if ext_rx
                .borrow()
                .extensions
                .first()
                .is_some_and(|e| e.ui_tree.is_some())
            {
                break;
            }
            ext_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("enabled extension should emit initial UiTree");

    // 3. Connect phone peer over real mTLS QUIC and open `org.anchor.ui@1`.
    let phone_peers = PeersHandle::start(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity: phone_id,
        session_identity: SessionIdentity {
            node_id: phone_node,
            display_name: "test-phone".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            endpoints: vec![],
        },
    })
    .unwrap();

    desk_peers
        .add_trusted_peer(TrustedPeer {
            id: PeerId(phone_node),
            display_name: "test-phone".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: phone_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone_peers
        .add_trusted_peer(TrustedPeer {
            id: PeerId(desk_node),
            display_name: "test-desktop".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            certificate_fingerprint: desk_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone_peers
        .record_address(
            PeerId(desk_node),
            PeerEndpoint::Udp(desk_addr),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();

    let mut phone_events = phone_peers.subscribe();
    phone_peers.connect(PeerId(desk_node)).await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(PeerEvent::Connected { peer, .. }) = phone_events.recv().await
                && peer == PeerId(desk_node)
            {
                break;
            }
        }
    })
    .await
    .expect("phone should connect");

    let (session, cap_id) = open_peer_capability(
        &phone_peers,
        PeerId(desk_node),
        ui::ENDPOINT_ID,
        ui::CAPABILITY_NAME,
        ui::CAPABILITY_MAJOR,
    )
    .await
    .expect("open org.anchor.ui@1");

    // Receive initial ExtensionCatalog with Desk Lamp + custom PNG icon.
    let catalog = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::CapabilityRecord {
                        capability_session_id,
                        type_url,
                        payload,
                    },
                ..
            }) = phone_events.recv().await
                && capability_session_id == cap_id
                && type_url == ui::CATALOG_TYPE_URL
            {
                return ui::decode_catalog(&payload).unwrap();
            }
        }
    })
    .await
    .expect("should receive ExtensionCatalog");

    assert_eq!(catalog.extensions.len(), 1);
    assert_eq!(catalog.extensions[0].id, "com.example.blelight");
    assert_eq!(catalog.extensions[0].icon_png, TINY_PNG);
    assert!(catalog.extensions[0].ui_tree.is_some());

    // 4. Send Toggle(false) over QUIC -> script updates UiTree -> phone receives UiTreeUpdate.
    session
        .send_record(
            cap_id,
            ui::EVENT_TYPE_URL,
            ui::encode_event(&ui::UiEvent {
                extension_id: "com.example.blelight".into(),
                action_id: "power".into(),
                payload: Some(ui::UiEventPayload::ToggleValue(false)),
            }),
        )
        .await
        .unwrap();

    let update = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::CapabilityRecord {
                        capability_session_id,
                        type_url,
                        payload,
                    },
                ..
            }) = phone_events.recv().await
                && capability_session_id == cap_id
                && type_url == ui::TREE_UPDATE_TYPE_URL
            {
                return ui::decode_tree_update(&payload).unwrap();
            }
        }
    })
    .await
    .expect("should receive UiTreeUpdate after toggle");

    let card = match update.ui_tree.unwrap().root.unwrap().kind.unwrap() {
        ui::UiNodeKind::Card(c) => c,
        other => panic!("expected card, got {other:?}"),
    };
    let toggle = match card.children[0].kind.as_ref().unwrap() {
        ui::UiNodeKind::Toggle(t) => t,
        other => panic!("expected toggle, got {other:?}"),
    };
    assert!(!toggle.checked, "toggle should now be off");

    // 5. Trigger a crash in the script -> isolated to ExtensionStatus::Error with stderr,
    //    QUIC session stays alive!
    session
        .send_record(
            cap_id,
            ui::EVENT_TYPE_URL,
            ui::encode_event(&ui::UiEvent {
                extension_id: "com.example.blelight".into(),
                action_id: "crash".into(),
                payload: Some(ui::UiEventPayload::Click(true)),
            }),
        )
        .await
        .unwrap();

    let err_update = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::CapabilityRecord {
                        capability_session_id,
                        type_url,
                        payload,
                    },
                ..
            }) = phone_events.recv().await
                && capability_session_id == cap_id
                && type_url == ui::TREE_UPDATE_TYPE_URL
            {
                let u = ui::decode_tree_update(&payload).unwrap();
                if u.status == ui::ExtensionStatus::Error as i32 {
                    return u;
                }
            }
        }
    })
    .await
    .expect("should receive Error status on crash");
    assert!(
        err_update.error.contains("simulated BLE dongle failure"),
        "expected stderr in error, got: {}",
        err_update.error
    );

    phone_peers.shutdown().await;
    core.shutdown().await;
}
