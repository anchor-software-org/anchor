//! End-to-end two-machine QUIC integration test for Find My Phone / Remote Ring
//! (`DeviceRing` over `org.anchor.device@1`).

use std::time::Duration;

use anchor_core::{AnchorCore, CoreConfig, EnvironmentCapabilities, VirtualOutputBackend};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerId, SHA256_BYTES, SessionIdentity, TrustedPeer, device, v2,
};
use rcgen::generate_simple_self_signed;

struct TestMachine {
    id: PeerId,
    fp: [u8; SHA256_BYTES],
    name: String,
    core: AnchorCore,
    _dir: tempfile::TempDir,
}

impl TestMachine {
    fn start(byte: u8, name: &str) -> Self {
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
                    device_kind: v2::DeviceKind::Desktop as i32,
                    endpoints: vec![v2::EndpointAdvertisement {
                        endpoint_id: "io.anchor.desktop".into(),
                        capabilities: vec![device::advertisement()],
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

async fn pair_and_connect(a: &TestMachine, b: &TestMachine) {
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
            device_kind: v2::DeviceKind::Desktop as i32,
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
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("peers did not reach Connected state");
}

#[tokio::test]
async fn device_ring_round_trip_and_disconnect_cleanup_over_quic() {
    let desktop = TestMachine::start(0x41, "desktop");
    let phone = TestMachine::start(0x42, "phone");
    pair_and_connect(&desktop, &phone).await;

    let mut phone_dev_rx = phone.core.device.watch();
    let mut desktop_dev_rx = desktop.core.device.watch();

    // 1. Desktop rings phone (active = true).
    desktop
        .core
        .device
        .ring_peer(phone.id, true, "Find My Phone")
        .await
        .expect("ring_peer active=true");
    assert!(desktop.core.device.is_ringing(phone.id));

    let phone_got_start = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let st = phone_dev_rx.borrow().clone();
            if st.ringing_peers.contains(&desktop.id)
                && st.last_ring_event == Some((desktop.id, true, "Find My Phone".into()))
            {
                return true;
            }
            if phone_dev_rx.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .expect("timeout waiting for DeviceRing(active=true) on phone");
    assert!(phone_got_start);

    // 2. Phone user taps "Found It / Stop Ringing" -> sends active = false back to desktop.
    phone
        .core
        .device
        .ring_peer(desktop.id, false, "found")
        .await
        .expect("ring_peer active=false from phone");
    assert!(!phone.core.device.is_ringing(desktop.id));

    let desktop_got_stop = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let st = desktop_dev_rx.borrow().clone();
            if !st.ringing_peers.contains(&phone.id)
                && st.last_ring_event == Some((phone.id, false, "found".into()))
            {
                return true;
            }
            if desktop_dev_rx.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .expect("timeout waiting for DeviceRing(active=false) on desktop");
    assert!(desktop_got_stop);

    // 3. Start ringing again, then disconnect -> ringing_peers must auto-clear.
    desktop
        .core
        .ring_peer(phone.id, true, "second ring")
        .await
        .expect("second ring_peer active=true");
    assert!(desktop.core.device.is_ringing(phone.id));

    desktop
        .core
        .peers
        .disconnect(phone.id)
        .await
        .expect("disconnect phone");

    let cleared_on_disconnect = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if !desktop_dev_rx.borrow().ringing_peers.contains(&phone.id) {
                return true;
            }
            if desktop_dev_rx.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .expect("timeout waiting for ringing_peers to clear on disconnect");
    assert!(cleared_on_disconnect);
}
