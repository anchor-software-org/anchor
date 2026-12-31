use std::time::Duration;

use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerError, PeerEvent, PeerId, PeersHandle, SHA256_BYTES, SessionIdentity, TrustState,
    TrustedPeer, clipboard, files, pairing, screen, v2,
};
use rcgen::generate_simple_self_signed;

struct TestNode {
    id: PeerId,
    fp: [u8; SHA256_BYTES],
    name: String,
    kind: v2::DeviceKind,
    handle: PeersHandle,
}

impl TestNode {
    fn start(
        byte: u8,
        name: &str,
        kind: v2::DeviceKind,
        caps: Vec<v2::CapabilityAdvertisement>,
    ) -> Self {
        let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
        let identity =
            EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
        let fp = identity.certificate_fingerprint().unwrap();
        let handle = PeersHandle::start(EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity,
            session_identity: SessionIdentity {
                node_id: [byte; NODE_ID_BYTES],
                display_name: name.into(),
                device_kind: kind as i32,
                endpoints: vec![v2::EndpointAdvertisement {
                    endpoint_id: "io.anchor.node".into(),
                    capabilities: caps,
                }],
            },
        })
        .unwrap();
        Self {
            id: PeerId([byte; NODE_ID_BYTES]),
            fp,
            name: name.into(),
            kind,
            handle,
        }
    }

    async fn pair_with(&self, other: &TestNode) {
        self.handle
            .add_trusted_peer(TrustedPeer {
                id: other.id,
                display_name: other.name.clone(),
                device_kind: other.kind as i32,
                certificate_fingerprint: other.fp,
                server_name: "anchor.local".into(),
            })
            .await
            .unwrap();
        self.handle
            .record_address(
                other.id,
                PeerEndpoint::Udp(other.handle.local_addr()),
                LinkKind::LanWifi,
            )
            .await
            .unwrap();
    }
}

async fn wait_connected(handle: &PeersHandle, peer: PeerId) {
    let mut rx = handle.watch();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if rx.borrow().iter().any(|p| {
                p.id == peer && matches!(p.connection, PeerConnectionState::Connected { .. })
            }) {
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("peer should become connected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_peer_mesh_survives_taking_one_computer_offline() {
    let phone_a = TestNode::start(
        0x11,
        "Phone A",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement(), files::advertisement()],
    );
    let phone_b = TestNode::start(
        0x22,
        "Phone B",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement(), files::advertisement()],
    );
    let linux_1 = TestNode::start(
        0x33,
        "Linux Laptop",
        v2::DeviceKind::Desktop,
        vec![
            clipboard::advertisement(),
            files::advertisement(),
            screen::advertisement(),
        ],
    );
    let linux_2 = TestNode::start(
        0x44,
        "Linux Workstation",
        v2::DeviceKind::Desktop,
        vec![
            clipboard::advertisement(),
            files::advertisement(),
            screen::advertisement(),
        ],
    );

    // Pair Phone A <-> Phone B, Phone A <-> Linux 1, Phone B <-> Linux 2, Linux 1 <-> Linux 2.
    for (x, y) in [
        (&phone_a, &phone_b),
        (&phone_a, &linux_1),
        (&phone_b, &linux_2),
        (&linux_1, &linux_2),
    ] {
        x.pair_with(y).await;
        y.pair_with(x).await;
    }

    // Establish all 4 direct links concurrently.
    let (r1, r2, r3, r4) = tokio::join!(
        phone_a.handle.connect(phone_b.id),
        phone_a.handle.connect(linux_1.id),
        phone_b.handle.connect(linux_2.id),
        linux_1.handle.connect(linux_2.id),
    );
    r1.unwrap();
    r2.unwrap();
    r3.unwrap();
    r4.unwrap();

    wait_connected(&phone_b.handle, phone_a.id).await;
    wait_connected(&linux_1.handle, phone_a.id).await;
    wait_connected(&linux_2.handle, phone_b.id).await;
    wait_connected(&linux_2.handle, linux_1.id).await;

    // Capability discovery reflects asymmetric roles cleanly:
    // Linux peers advertise screen; Phone peers do not.
    assert!(
        phone_a
            .handle
            .peer(linux_1.id)
            .unwrap()
            .has_capability(screen::CAPABILITY_NAME, screen::CAPABILITY_MAJOR)
    );
    assert!(
        !phone_a
            .handle
            .peer(phone_b.id)
            .unwrap()
            .has_capability(screen::CAPABILITY_NAME, screen::CAPABILITY_MAJOR)
    );

    // Shut down Linux Laptop completely.
    linux_1.handle.shutdown().await;

    // Phone A <-> Phone B and Phone B <-> Linux Workstation must remain live and usable.
    let (_, sess_ab) = phone_a
        .handle
        .active_session(phone_b.id)
        .await
        .unwrap()
        .expect("Phone A <-> Phone B must remain active");
    let (_, sess_bl2) = phone_b
        .handle
        .active_session(linux_2.id)
        .await
        .unwrap()
        .expect("Phone B <-> Linux 2 must remain active");

    sess_ab.ping(101).await.unwrap();
    sess_bl2.ping(202).await.unwrap();

    phone_a.handle.shutdown().await;
    phone_b.handle.shutdown().await;
    linux_2.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_dial_converges_to_one_session() {
    let a = TestNode::start(
        0x10,
        "Peer A",
        v2::DeviceKind::Desktop,
        vec![clipboard::advertisement()],
    );
    let b = TestNode::start(
        0x20,
        "Peer B",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement()],
    );
    a.pair_with(&b).await;
    b.pair_with(&a).await;

    // Both dial each other simultaneously. The losing dial may legitimately be
    // closed mid-handshake by the tie-breaker winner while the winning session
    // is installed on both peers.
    let (res_a, res_b) = tokio::join!(a.handle.connect(b.id), b.handle.connect(a.id));
    assert!(
        res_a.is_ok() || res_b.is_ok(),
        "at least one side of a simultaneous dial must succeed: a={res_a:?}, b={res_b:?}"
    );

    // Give the losing duplicate a moment to close cleanly and both sides to install the winner.
    tokio::time::sleep(Duration::from_millis(80)).await;

    let (_, sess_a) = a
        .handle
        .active_session(b.id)
        .await
        .unwrap()
        .expect("A must hold one active session to B");
    let (_, sess_b) = b
        .handle
        .active_session(a.id)
        .await
        .unwrap()
        .expect("B must hold one active session to A");

    // Both sides can send control messages over the surviving session.
    sess_a.ping(7).await.unwrap();
    sess_b.ping(8).await.unwrap();

    a.handle.shutdown().await;
    b.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disconnect_only_changes_that_peers_dial_seq() {
    let kind = v2::DeviceKind::Phone;
    let pc = TestNode::start(0x01, "PC", v2::DeviceKind::Desktop, vec![]);
    let phone = TestNode::start(0x02, "Phone", kind, vec![]);
    let tablet = TestNode::start(0x03, "Tablet", kind, vec![]);
    for device in [&phone, &tablet] {
        pc.pair_with(device).await;
        device.pair_with(&pc).await;
    }
    // What the PC sent a device in the handshake.
    async fn dial_seq_from_pc(device: &TestNode, pc: &TestNode) -> u64 {
        device.handle.connect(pc.id).await.unwrap();
        wait_connected(&pc.handle, device.id).await;
        let (_, session) = device.handle.active_session(pc.id).await.unwrap().unwrap();
        session.peer().dial_seq
    }

    let first = dial_seq_from_pc(&tablet, &pc).await;
    let mut events = pc.handle.subscribe();
    tablet.handle.disconnect(pc.id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(events.recv().await, Ok(PeerEvent::Disconnected { .. })) {}
    })
    .await
    .expect("the PC must notice the tablet leaving");

    assert_eq!(dial_seq_from_pc(&phone, &pc).await, first);
    assert_eq!(dial_seq_from_pc(&tablet, &pc).await, first + 1);

    for node in [&pc, &phone, &tablet] {
        node.handle.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_unpair_closes_session_and_rejects_reconnect() {
    let a = TestNode::start(
        0x01,
        "Desktop",
        v2::DeviceKind::Desktop,
        vec![clipboard::advertisement()],
    );
    let b = TestNode::start(
        0x02,
        "Phone",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement()],
    );
    a.pair_with(&b).await;
    b.pair_with(&a).await;

    a.handle.connect(b.id).await.unwrap();
    wait_connected(&b.handle, a.id).await;

    // Live unpair on Desktop.
    a.handle.unpair(b.id).await.unwrap();
    assert_eq!(a.handle.peer(b.id).unwrap().trust, TrustState::Revoked);
    assert!(a.handle.active_session(b.id).await.unwrap().is_none());

    // Reconnect from Desktop must be rejected as Revoked.
    let err = a.handle.connect(b.id).await.unwrap_err();
    assert!(matches!(err, PeerError::Revoked));

    a.handle.shutdown().await;
    b.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_ipv4_pairing_works_without_discovery() {
    let laptop = TestNode::start(
        0x55,
        "Laptop",
        v2::DeviceKind::Desktop,
        vec![clipboard::advertisement()],
    );
    let phone = TestNode::start(
        0x66,
        "Phone",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement()],
    );

    let expected_number = pairing::number(&laptop.fp, &phone.fp);
    let mut phone_events = phone.handle.subscribe();
    let phone_handle = phone.handle.clone();
    let approve_task = tokio::spawn(async move {
        loop {
            if let Ok(PeerEvent::PairingRequested(req)) = phone_events.recv().await {
                assert_eq!(req.peer_id, PeerId([0x55; NODE_ID_BYTES]));
                assert_eq!(req.display_name, "Laptop");
                assert_eq!(req.number, expected_number);
                phone_handle
                    .respond_to_pairing(req.pairing_id, true)
                    .await
                    .unwrap();
                break;
            }
        }
    });

    // Laptop knows ONLY Phone's raw IPv4 SocketAddr (no mDNS, no QR, no prior trust).
    let paired_id = laptop
        .handle
        .pair_address(phone.handle.local_addr())
        .await
        .unwrap();
    approve_task.await.unwrap();

    assert_eq!(
        laptop.handle.peer(paired_id).unwrap().trust,
        TrustState::Trusted
    );
    assert_eq!(
        phone.handle.peer(laptop.id).unwrap().trust,
        TrustState::Trusted
    );

    laptop.handle.shutdown().await;
    phone.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_ipv4_pairing_rejection_keeps_both_peers_untrusted() {
    let laptop = TestNode::start(
        0x75,
        "Laptop",
        v2::DeviceKind::Desktop,
        vec![clipboard::advertisement()],
    );
    let phone = TestNode::start(
        0x76,
        "Phone",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement()],
    );

    let mut phone_events = phone.handle.subscribe();
    let phone_handle = phone.handle.clone();
    let reject_task = tokio::spawn(async move {
        loop {
            if let Ok(PeerEvent::PairingRequested(req)) = phone_events.recv().await {
                phone_handle
                    .respond_to_pairing(req.pairing_id, false)
                    .await
                    .unwrap();
                break;
            }
        }
    });

    let err = laptop
        .handle
        .pair_address(phone.handle.local_addr())
        .await
        .unwrap_err();
    reject_task.await.unwrap();

    assert!(matches!(err, PeerError::PairingRejected));
    assert!(laptop.handle.trusted_peers().await.unwrap().is_empty());
    assert!(phone.handle.trusted_peers().await.unwrap().is_empty());

    laptop.handle.shutdown().await;
    phone.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_the_other_device_gave_up_cannot_be_approved() {
    let laptop = TestNode::start(0x77, "Laptop", v2::DeviceKind::Desktop, vec![]);
    let phone = TestNode::start(0x78, "Phone", v2::DeviceKind::Phone, vec![]);
    let mut events = phone.handle.subscribe();
    let asking = laptop.handle.clone();
    let addr = phone.handle.local_addr();
    tokio::spawn(async move { asking.pair_address(addr).await });

    let mut requested = None;
    let withdrawn = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap() {
                PeerEvent::PairingRequested(request) => {
                    requested = Some(request.pairing_id);
                    laptop.handle.shutdown().await;
                }
                PeerEvent::PairingWithdrawn { pairing_id } => return pairing_id,
                _ => {}
            }
        }
    })
    .await
    .expect("the request should be withdrawn");
    assert_eq!(Some(withdrawn), requested);

    let answer = phone.handle.respond_to_pairing(withdrawn, true).await;
    assert!(matches!(answer, Err(PeerError::UnknownPairingRequest(_))));
    assert!(phone.handle.trusted_peers().await.unwrap().is_empty());
    phone.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_mdns_cert_fingerprint_never_creates_duplicate_peer() {
    let desktop = TestNode::start(
        0x71,
        "Desktop",
        v2::DeviceKind::Desktop,
        vec![clipboard::advertisement()],
    );
    let phone_node_id = PeerId([0x88; NODE_ID_BYTES]);
    let phone_cert_fp = [0x99; 32];

    desktop
        .handle
        .add_trusted_peer(TrustedPeer {
            id: phone_node_id,
            display_name: "SM-S931W".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: phone_cert_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();

    // Simulate a stale/legacy mDNS packet advertising the phone's cert fingerprint
    // as its `node_id`: must be ignored and never create a duplicate untrusted peer.
    let stale_addr: std::net::SocketAddr = "10.0.0.55:5027".parse().unwrap();
    desktop
        .handle
        .record_discovered(
            PeerId(phone_cert_fp),
            Some("SM-S931W".into()),
            PeerEndpoint::Udp(stale_addr),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();

    let peers = desktop.handle.trusted_peers().await.unwrap();
    assert_eq!(peers.len(), 1);
    assert_eq!(desktop.handle.peers().len(), 1);
    assert!(desktop.handle.peer(PeerId(phone_cert_fp)).is_none());

    // A genuinely new unpaired LAN device discovered with a name shows up with that name.
    let new_peer = PeerId([0xAA; NODE_ID_BYTES]);
    desktop
        .handle
        .record_discovered(
            new_peer,
            Some("Nearby Tablet".into()),
            PeerEndpoint::Udp("10.0.0.99:5027".parse().unwrap()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();
    let _ = desktop.handle.trusted_peers().await.unwrap();
    let snap = desktop.handle.peer(new_peer).expect("nearby peer recorded");
    assert_eq!(snap.display_name, "Nearby Tablet");
    assert_eq!(snap.trust, TrustState::Untrusted);

    desktop.handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_tells_the_other_device_before_it_returns() {
    let desktop = TestNode::start(
        0x72,
        "Desktop",
        v2::DeviceKind::Desktop,
        vec![clipboard::advertisement()],
    );
    let phone = TestNode::start(
        0x73,
        "Phone",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement()],
    );
    desktop.pair_with(&phone).await;
    phone.pair_with(&desktop).await;
    let mut events = phone.handle.subscribe();
    desktop.handle.connect(phone.id).await.unwrap();
    wait_connected(&phone.handle, desktop.id).await;

    let gone = tokio::spawn(async move {
        while !matches!(events.recv().await, Ok(PeerEvent::Disconnected { .. })) {}
    });
    let start = std::time::Instant::now();
    desktop.handle.shutdown().await;
    assert!(start.elapsed() < Duration::from_secs(1));
    tokio::time::timeout(Duration::from_millis(500), gone)
        .await
        .expect("the phone heard at once")
        .unwrap();

    // Quitting twice, or with nothing connected, doesn't wait for anyone.
    desktop.handle.shutdown().await;
    phone.handle.shutdown().await;
}
