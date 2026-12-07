//! Real-QUIC network edge-case, disconnect storm, and concurrency gauntlet for Anchor v2.

use std::time::Duration;

use anchor_core::{
    AnchorCore, CoreConfig, DisplayMode, DisplaySessionState, EnvironmentCapabilities,
    OperationState, VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerId, PeersHandle, SHA256_BYTES, SessionIdentity, TrustedPeer, clipboard, files, screen, v2,
};
use rcgen::generate_simple_self_signed;

struct Node {
    id: PeerId,
    fp: [u8; SHA256_BYTES],
    name: String,
    kind: v2::DeviceKind,
    core: AnchorCore,
    _dir: tempfile::TempDir,
}

impl Node {
    fn start(byte: u8, name: &str, kind: v2::DeviceKind) -> Self {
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
                    device_kind: kind as i32,
                    endpoints: vec![v2::EndpointAdvertisement {
                        endpoint_id: "io.anchor.node".into(),
                        capabilities: vec![
                            screen::advertisement(),
                            clipboard::advertisement(),
                            files::advertisement(),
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
            kind,
            core,
            _dir: dir,
        }
    }

    async fn pair_with(&self, other: &Node) {
        self.core
            .peers
            .add_trusted_peer(TrustedPeer {
                id: other.id,
                display_name: other.name.clone(),
                device_kind: other.kind as i32,
                certificate_fingerprint: other.fp,
                server_name: "anchor.local".into(),
            })
            .await
            .unwrap();
        self.core
            .peers
            .record_address(
                other.id,
                PeerEndpoint::Udp(other.core.peers.local_addr()),
                LinkKind::LanWifi,
            )
            .await
            .unwrap();
    }
}

async fn wait_connected(peers: &PeersHandle, target: PeerId) {
    let mut rx = peers.watch();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if rx.borrow().iter().any(|p| {
                p.id == target && matches!(p.connection, PeerConnectionState::Connected { .. })
            }) {
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("peer should connect");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rapid_disconnect_reconnect_storm_preserves_monotonic_generations_and_delivery() {
    let laptop = Node::start(0xB0, "Laptop", v2::DeviceKind::Desktop);
    let phone = Node::start(0xB1, "Phone", v2::DeviceKind::Phone);
    laptop.pair_with(&phone).await;
    phone.pair_with(&laptop).await;

    let mut prev_gen = 0u64;
    for round in 1u64..=8 {
        let cur_gen = laptop.core.peers.connect(phone.id).await.unwrap();
        assert!(cur_gen.0 > prev_gen, "generation must strictly increase across reconnects");
        prev_gen = cur_gen.0;
        wait_connected(&phone.core.peers, laptop.id).await;

        let msg = format!("storm-round-{round}");
        let (_, res) = laptop
            .core
            .clipboard
            .send_text(msg.clone(), &[phone.id])
            .await
            .unwrap();
        assert_eq!(res, vec![(phone.id, OperationState::Sent)]);

        let mut rx = phone.core.clipboard.watch();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if rx.borrow().last_applied_text.as_deref() == Some(msg.as_str()) {
                    return;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("clipboard must deliver after reconnect");

        laptop.core.peers.disconnect(phone.id).await.unwrap();
    }

    laptop.core.shutdown().await;
    phone.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_multi_size_file_transfers_and_peer_failure_isolation() {
    let laptop = Node::start(0xC0, "Laptop", v2::DeviceKind::Desktop);
    let phone_a = Node::start(0xC1, "Phone A", v2::DeviceKind::Phone);
    let phone_b = Node::start(0xC2, "Phone B", v2::DeviceKind::Phone);

    for p in [&phone_a, &phone_b] {
        laptop.pair_with(p).await;
        p.pair_with(&laptop).await;
        laptop.core.peers.connect(p.id).await.unwrap();
        wait_connected(&p.core.peers, laptop.id).await;
    }

    // Start independent display sessions on both phones.
    let disp_a = laptop
        .core
        .display
        .start_session(
            phone_a.id,
            DisplayMode::Extend {
                width: 1920,
                height: 1080,
                refresh_mhz: Some(60_000),
            },
        )
        .await
        .unwrap();
    let disp_b = laptop
        .core
        .display
        .start_session(
            phone_b.id,
            DisplayMode::Extend {
                width: 1280,
                height: 720,
                refresh_mhz: Some(60_000),
            },
        )
        .await
        .unwrap();

    // Prepare boundary file sizes: 0 bytes, 1 byte, 64 KiB, 1 MiB.
    let dir = laptop.core.files.state().shared_folder;
    let sizes = [
        ("empty.bin", vec![]),
        ("one.bin", vec![0x7F]),
        ("medium.bin", vec![0xAB; 64 * 1024]),
        ("large.bin", vec![0xCD; 1024 * 1024]),
    ];
    let mut paths = Vec::new();
    for (name, data) in &sizes {
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        paths.push(p);
    }

    // Hard-kill Phone B while streaming all 4 boundary files to Phone A!
    let kill_b = phone_b.core.shutdown();
    let send_a = laptop.core.files.send_files(phone_a.id, paths);
    let (_, send_res) = tokio::join!(kill_b, send_a);
    let op_ids = send_res.unwrap();
    assert_eq!(op_ids.len(), 4);

    // Every single file on Phone A must match byte-for-byte.
    let mut a_files_rx = phone_a.core.files.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let done = a_files_rx
                .borrow()
                .transfers
                .iter()
                .filter(|t| t.state == OperationState::Completed)
                .count();
            if done >= 4 {
                return;
            }
            a_files_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("phone A should complete all 4 inbound files");
    let dest_dir = phone_a.core.files.state().shared_folder;
    for (name, expected) in &sizes {
        assert_eq!(std::fs::read(dest_dir.join(name)).unwrap(), *expected);
    }

    // Phone A's display session must still be Live while Phone B's transitions to Disconnected.
    let mut disp_rx = laptop.core.display.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let st = disp_rx.borrow().clone();
            let a = st.sessions.iter().find(|s| s.id == disp_a).unwrap();
            let b = st.sessions.iter().find(|s| s.id == disp_b).unwrap();
            if b.state == DisplaySessionState::Disconnected {
                assert_eq!(a.state, DisplaySessionState::Live);
                return;
            }
            disp_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("Phone B disconnect must isolate Phone A");

    laptop.core.shutdown().await;
    phone_a.core.shutdown().await;
}
