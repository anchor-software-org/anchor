use std::{fs, os::unix::fs::PermissionsExt, sync::Arc, time::Duration};

use anchor_core::{
    AnchorCore, CapabilityRegistry, EnvironmentCapabilities, NoopBluetoothBackend,
    VirtualOutputBackend, open_peer_capability,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, PeerEndpoint, PeerEvent, PeerId, PeersHandle,
    SessionEvent, SessionIdentity, TrustedPeer, ui, v2,
};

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

async fn recv_record(
    events: &mut tokio::sync::broadcast::Receiver<PeerEvent>,
    cap_id: u64,
    want_url: &str,
) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::CapabilityRecord {
                        capability_session_id,
                        type_url,
                        payload,
                    },
                ..
            }) = events.recv().await
                && capability_session_id == cap_id
                && type_url == want_url
            {
                return payload;
            }
        }
    })
    .await
    .expect("timed out waiting for capability record")
}

#[tokio::test]
async fn local_extension_stdio_quic_roundtrip_and_crash_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let ext_root = tmp.path().join("extensions");
    let lamp_dir = ext_root.join("ble-lamp");
    fs::create_dir_all(&lamp_dir).unwrap();
    fs::write(lamp_dir.join("icon.png"), TINY_PNG).unwrap();

    let script = lamp_dir.join("run.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
emit() { printf '{"type":"ui","tree":{"type":"card","title":"Desk Lamp","children":[{"type":"toggle","id":"power","label":"Power","checked":%s}]}}\n' "$1"; }
emit true
while IFS= read -r line; do
  case "$line" in
    *'"toggle":false'*) emit false ;;
    *'"action_id":"crash"'*) echo "simulated BLE dongle failure" >&2; exit 1 ;;
  esac
done
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        lamp_dir.join("manifest.json"),
        r#"{"id":"com.example.blelight","name":"Desk Lamp","icon":"icon.png","exec":["./run.sh"]}"#,
    )
    .unwrap();

    let (desk_id, desk_node, desk_fp) = make_identity(0x11);
    let (phone_id, phone_node, phone_fp) = make_identity(0x22);

    let desk_peers = PeersHandle::start(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity: desk_id,
        session_identity: SessionIdentity {
            node_id: desk_node,
            display_name: "desktop".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            endpoints: vec![ui::endpoint_advertisement()],
        },
    })
    .unwrap();

    let core = AnchorCore::from_peers_with_extensions(
        desk_peers.clone(),
        tmp.path().to_path_buf(),
        EnvironmentCapabilities::default(),
        Box::new(VirtualOutputBackend::default()),
        Arc::new(NoopBluetoothBackend),
        CapabilityRegistry::new(),
        ext_root,
        tmp.path().join("enabled_extensions.json"),
    );

    // Discovered with custom PNG icon and disabled until explicitly enabled.
    let mut ext_rx = core.extensions.watch();
    tokio::time::timeout(Duration::from_secs(3), ext_rx.wait_for(|s| !s.extensions.is_empty()))
        .await
        .unwrap()
        .unwrap();
    {
        let rec = &ext_rx.borrow().extensions[0];
        assert!(!rec.enabled && rec.status == ui::ExtensionStatus::Stopped);
        assert_eq!(rec.icon_png, TINY_PNG);
    }

    core.extensions.set_enabled("com.example.blelight", true);
    tokio::time::timeout(
        Duration::from_secs(3),
        ext_rx.wait_for(|s| s.extensions.first().is_some_and(|e| e.ui_tree.is_some())),
    )
    .await
    .unwrap()
    .unwrap();

    let phone_peers = PeersHandle::start(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity: phone_id,
        session_identity: SessionIdentity {
            node_id: phone_node,
            display_name: "phone".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            endpoints: vec![],
        },
    })
    .unwrap();

    desk_peers
        .add_trusted_peer(TrustedPeer {
            id: PeerId(phone_node),
            display_name: "phone".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: phone_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone_peers
        .add_trusted_peer(TrustedPeer {
            id: PeerId(desk_node),
            display_name: "desktop".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            certificate_fingerprint: desk_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone_peers
        .record_address(
            PeerId(desk_node),
            PeerEndpoint::Udp(desk_peers.local_addr()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();

    let mut events = phone_peers.subscribe();
    phone_peers.connect(PeerId(desk_node)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(events.recv().await, Ok(PeerEvent::Connected { peer, .. }) if peer == PeerId(desk_node)) {}
    })
    .await
    .unwrap();

    let (session, cap_id) = open_peer_capability(
        &phone_peers,
        PeerId(desk_node),
        ui::ENDPOINT_ID,
        ui::CAPABILITY_NAME,
        ui::CAPABILITY_MAJOR,
    )
    .await
    .unwrap();

    // Initial catalog includes custom PNG icon, followed by individual UiTreeUpdate.
    let catalog = ui::decode_catalog(&recv_record(&mut events, cap_id, ui::CATALOG_TYPE_URL).await).unwrap();
    assert_eq!(catalog.extensions.len(), 1);
    assert_eq!(catalog.extensions[0].icon_png, TINY_PNG);
    let init_tree = ui::decode_tree_update(&recv_record(&mut events, cap_id, ui::TREE_UPDATE_TYPE_URL).await).unwrap();
    assert!(init_tree.ui_tree.is_some());

    // Toggle round-trip over QUIC -> stdio -> UiTreeUpdate.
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
    let update = ui::decode_tree_update(&recv_record(&mut events, cap_id, ui::TREE_UPDATE_TYPE_URL).await).unwrap();
    let ui::UiNodeKind::Card(card) = update.ui_tree.unwrap().root.unwrap().kind.unwrap() else {
        panic!("expected card");
    };
    let ui::UiNodeKind::Toggle(tog) = card.children[0].kind.as_ref().unwrap() else {
        panic!("expected toggle");
    };
    assert!(!tog.checked);

    // Script crash isolates into ExtensionStatus::Error with captured stderr.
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
    let err = loop {
        let u = ui::decode_tree_update(&recv_record(&mut events, cap_id, ui::TREE_UPDATE_TYPE_URL).await).unwrap();
        if u.status == ui::ExtensionStatus::Error as i32 {
            break u;
        }
    };
    assert!(err.error.contains("simulated BLE dongle failure"));

    phone_peers.shutdown().await;
    core.shutdown().await;
}
