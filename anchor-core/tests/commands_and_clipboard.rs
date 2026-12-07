//! End-to-end two-machine QUIC tests for:
//! 1. Remote command creation & execution between two AnchorCore peers.
//! 2. Clipboard auto-send (`on_local_copy`) with strict remote echo suppression.
//! 3. Virtual display creation with phone DPI scale calculation.

use std::time::Duration;

use anchor_core::{
    AnchorCore, CoreConfig, EnvironmentCapabilities, PeerDisplayInfo, SavedCommand,
    VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerId, SHA256_BYTES, SessionIdentity, TrustedPeer, clipboard, commands, device, screen, v2,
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
                        capabilities: vec![
                            clipboard::advertisement(),
                            commands::advertisement(),
                            screen::advertisement(),
                            device::advertisement(),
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
        .record_address(b.id, PeerEndpoint::Udp(b.core.peers.local_addr()), LinkKind::LanWifi)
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
        .record_address(a.id, PeerEndpoint::Udp(a.core.peers.local_addr()), LinkKind::LanWifi)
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
async fn commands_and_clipboard_auto_send_between_two_machines_over_quic() {
    let a = TestMachine::start(0x31, "machine-a");
    let b = TestMachine::start(0x32, "machine-b");
    pair_and_connect(&a, &b).await;

    // 1. Command creation + remote execution over real QUIC between Machine A and Machine B.
    let mut a_cmd_rx = a.core.commands.watch();
    a.core
        .commands
        .upsert(SavedCommand {
            id: "cmd-ping".into(),
            name: "Ping Host".into(),
            command: "echo pong".into(),
            description: "smoke test".into(),
            detach: false,
        })
        .await;
    let _ = tokio::time::timeout(Duration::from_secs(1), a_cmd_rx.changed()).await;
    assert_eq!(a.core.commands.state().saved.len(), 1);

    let op_id = a
        .core
        .commands
        .run_remote(b.id, "cmd-ping")
        .await
        .expect("run_remote A -> B");
    assert!(op_id.0 > 0);

    let mut b_cmd_rx = b.core.commands.watch();
    let received_cmd = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if b_cmd_rx
                .borrow()
                .incoming_runs
                .iter()
                .any(|(p, cid)| *p == a.id && cid == "cmd-ping")
            {
                return true;
            }
            if b_cmd_rx.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .expect("timeout waiting for remote command on Machine B");
    assert!(received_cmd);

    // 2. Clipboard auto-send (`on_local_copy`) from A -> B + strict echo suppression on B.
    let sent = a
        .core
        .clipboard
        .on_local_copy("copied-on-machine-a", &[b.id])
        .await
        .expect("on_local_copy A -> B");
    assert!(sent, "fresh local copy should auto-send");

    // Duplicate local copy on A is suppressed.
    let dup = a
        .core
        .clipboard
        .on_local_copy("copied-on-machine-a", &[b.id])
        .await
        .expect("duplicate check");
    assert!(!dup, "duplicate local copy must be suppressed");

    // Machine B receives the clipboard text over QUIC.
    let mut b_clip_rx = b.core.clipboard.watch();
    let received_clip = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if b_clip_rx.borrow().last_applied_text.as_deref() == Some("copied-on-machine-a") {
                return true;
            }
            if b_clip_rx.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .expect("timeout waiting for clipboard on Machine B");
    assert!(received_clip);

    // When Machine B's OS clipboard watcher sees the text we just applied from A,
    // `on_local_copy` MUST suppress it (zero echo loop!).
    let echoed = b
        .core
        .clipboard
        .on_local_copy("copied-on-machine-a", &[a.id])
        .await
        .expect("echo suppression check");
    assert!(!echoed, "remote clipboard text must never echo back");

    // 3. Phone DPI scale calculation + virtual display creation.
    let phone_info = PeerDisplayInfo {
        width: 1080,
        height: 2340,
        dpi: 420,
        battery_percent: 82,
        charging: false,
    };
    assert_eq!(phone_info.recommended_scale(), 2.75);
    let created = a
        .core
        .display
        .create_virtual_output(1080, 2340, Some(60_000), Some(phone_info.recommended_scale()))
        .await
        .expect("create virtual output with phone DPI scale");
    assert!(created.is_virtual);
    assert_eq!((created.width, created.height), (1080, 2340));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervised_command_can_be_tracked_and_killed_cleanly() {
    let m = TestMachine::start(0x61, "Workstation");
    m.core
        .commands
        .upsert(SavedCommand {
            id: "cmd-sleep".into(),
            name: "Long Sleep".into(),
            command: "sleep 30".into(),
            description: String::new(),
            detach: false,
        })
        .await;

    let run_id = m
        .core
        .commands
        .run_local("cmd-sleep")
        .await
        .expect("start supervised sleep");

    let mut rx = m.core.commands.watch();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if rx
                .borrow()
                .running
                .iter()
                .any(|r| r.run_id == run_id && r.command_id == "cmd-sleep" && r.pid > 0)
            {
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("supervised command should appear in running list");

    assert!(m.core.commands.kill_running(run_id).await);

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !rx.borrow().running.iter().any(|r| r.run_id == run_id) {
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("killed command should exit and clear from running list");

    m.core.shutdown().await;
}
