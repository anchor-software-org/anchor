use std::time::Duration;

use anchor_core::{
    AnchorCore, CapabilityStatus, CoreConfig, DisplayMode, DisplaySessionState,
    EnvironmentCapabilities, FileError, MediaTrack, OperationId, OperationState,
    RemoteInputEvent, SessionKind, VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerId, PeersHandle, SHA256_BYTES, SessionIdentity, TrustedPeer, clipboard, commands, files,
    input, media, notifications, screen, sms, v2,
};
use rcgen::generate_simple_self_signed;
use sha2::{Digest, Sha256};

struct Node {
    id: PeerId,
    fp: [u8; SHA256_BYTES],
    name: String,
    kind: v2::DeviceKind,
    core: AnchorCore,
    _dir: tempfile::TempDir,
}

impl Node {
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
                        capabilities: caps,
                    }],
                },
            },
            shared_folder: dir.path().to_path_buf(),
            environment: EnvironmentCapabilities {
                session: SessionKind::Wayland {
                    compositor: "sway".into(),
                },
                screen_capture: CapabilityStatus::available("wlr-screencopy"),
                virtual_displays: CapabilityStatus::available("swaymsg"),
                pointer_input: CapabilityStatus::available("wlr-virtual-pointer"),
                keyboard_input: CapabilityStatus::available("zwp-virtual-keyboard"),
                clipboard: CapabilityStatus::available("wl-clipboard"),
                webcam_sink: CapabilityStatus::available("v4l2loopback"),
                audio_bridge: CapabilityStatus::available("pipewire"),
            },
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
async fn multi_device_display_sessions_are_isolated_on_disconnect() {
    let laptop = Node::start(
        0x01,
        "Laptop",
        v2::DeviceKind::Desktop,
        vec![screen::advertisement()],
    );
    let phone_a = Node::start(
        0x02,
        "Phone A",
        v2::DeviceKind::Phone,
        vec![screen::advertisement()],
    );
    let phone_b = Node::start(
        0x03,
        "Phone B",
        v2::DeviceKind::Phone,
        vec![screen::advertisement()],
    );

    for phone in [&phone_a, &phone_b] {
        laptop.pair_with(phone).await;
        phone.pair_with(&laptop).await;
        laptop.core.peers.connect(phone.id).await.unwrap();
        wait_connected(&phone.core.peers, laptop.id).await;
    }

    // Start two independent extended displays: Output A -> Phone A, Output B -> Phone B.
    let sess_a = laptop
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
    let sess_b = laptop
        .core
        .display
        .start_session(
            phone_b.id,
            DisplayMode::Extend {
                width: 2360,
                height: 1640,
                refresh_mhz: Some(60_000),
            },
        )
        .await
        .unwrap();

    let state = laptop.core.display.state();
    assert_eq!(state.sessions.len(), 2);
    assert_ne!(state.sessions[0].output, state.sessions[1].output);

    // Disconnect Phone B — Session B becomes Disconnected, Session A stays Live & bound to Phone A.
    laptop.core.peers.disconnect(phone_b.id).await.unwrap();
    let mut rx = laptop.core.display.watch();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let s = rx.borrow().clone();
            let a = s.sessions.iter().find(|x| x.id == sess_a).unwrap();
            let b = s.sessions.iter().find(|x| x.id == sess_b).unwrap();
            if b.state == DisplaySessionState::Disconnected {
                assert_eq!(a.state, DisplaySessionState::Live);
                assert_eq!(a.peer, phone_a.id);
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    // Stopping Session A removes only A, leaving B intact.
    laptop.core.display.stop_session(sess_a).await.unwrap();
    let after_stop = laptop.core.display.state();
    assert_eq!(after_stop.sessions.len(), 1);
    assert_eq!(after_stop.sessions[0].id, sess_b);

    laptop.core.shutdown().await;
    phone_a.core.shutdown().await;
    phone_b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clipboard_receive_deduplicates_and_never_rebroadcasts() {
    let laptop = Node::start(
        0x10,
        "Laptop",
        v2::DeviceKind::Desktop,
        vec![clipboard::advertisement()],
    );
    let phone_a = PeerId([0x20; NODE_ID_BYTES]);

    // Receive from Phone A: applied once, zero outbound sends.
    let applied_first = laptop
        .core
        .clipboard
        .receive_from_peer(phone_a, OperationId(7), "hello-from-a")
        .await
        .unwrap();
    assert!(applied_first);
    assert_eq!(
        laptop.core.clipboard.state().last_applied_text.as_deref(),
        Some("hello-from-a")
    );
    assert_eq!(laptop.core.clipboard.state().outbound_sent_count, 0);

    // Duplicate (peer, op_id) is suppressed.
    let applied_dup = laptop
        .core
        .clipboard
        .receive_from_peer(phone_a, OperationId(7), "hello-from-a")
        .await
        .unwrap();
    assert!(!applied_dup);
    assert_eq!(laptop.core.clipboard.state().outbound_sent_count, 0);

    laptop.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_staging_publishes_only_after_sha256_integrity_check() {
    let laptop = Node::start(
        0x30,
        "Laptop",
        v2::DeviceKind::Desktop,
        vec![files::advertisement()],
    );
    let phone = PeerId([0x31; NODE_ID_BYTES]);
    let data = b"verified-file-payload".to_vec();
    let good_hash: [u8; 32] = Sha256::digest(&data).into();
    let bad_hash = [0xFF; 32];

    // Corrupt transfer must fail, leave no published file, and leave no temp file behind.
    let err = laptop
        .core
        .files
        .receive_staged_file(phone, "corrupt.bin", data.clone(), bad_hash)
        .await
        .unwrap_err();
    assert!(matches!(err, FileError::IntegrityMismatch));
    assert!(!laptop.core.files.state().shared_folder.join("corrupt.bin").exists());
    let leftovers: Vec<_> = std::fs::read_dir(&laptop.core.files.state().shared_folder)
        .unwrap()
        .collect();
    assert!(leftovers.is_empty(), "temp file must be cleaned up on failure");

    // Valid transfer publishes atomically and records Completed.
    let (_, final_path) = laptop
        .core
        .files
        .receive_staged_file(phone, "good.bin", data.clone(), good_hash)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&final_path).unwrap(), data);
    assert_eq!(
        laptop.core.files.state().transfers[0].state,
        OperationState::Completed
    );

    laptop.core.shutdown().await;
}

async fn expect_input(
    events: &mut tokio::sync::broadcast::Receiver<RemoteInputEvent>,
    hid_usage: u32,
    button: i32,
    pressed: bool,
) {
    let mut waiting = vec![
        RemoteInputEvent::KeyHid { hid_usage, pressed },
        RemoteInputEvent::PointerButton { button, pressed },
    ];
    tokio::time::timeout(Duration::from_secs(3), async {
        while !waiting.is_empty() {
            let event = events.recv().await.unwrap();
            waiting.retain(|expected| *expected != event);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never arrived: {waiting:?}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_releases_held_input_and_marks_sms_and_commands_outcome_unknown() {
    let laptop = Node::start(
        0x40,
        "Laptop",
        v2::DeviceKind::Desktop,
        vec![clipboard::advertisement(), input::advertisement()],
    );
    let phone = Node::start(
        0x41,
        "Phone",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement(), input::advertisement()],
    );
    laptop.pair_with(&phone).await;
    phone.pair_with(&laptop).await;
    let session_gen = laptop.core.peers.connect(phone.id).await.unwrap();
    wait_connected(&phone.core.peers, laptop.id).await;

    // Hold a key + mouse button, send an SMS, and start a remote command.
    let mut phone_input = phone.core.input.subscribe_events();
    laptop.core.input.key_down(phone.id, session_gen, 42).await;
    laptop.core.input.button_down(phone.id, session_gen, 1).await;
    let mut input_rx = laptop.core.input.watch();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let s = input_rx.borrow().clone();
            if s.held_keys_by_peer
                .get(&phone.id)
                .is_some_and(|k| k.contains(&42))
                && s.held_buttons_by_peer
                    .get(&phone.id)
                    .is_some_and(|b| b.contains(&1))
            {
                return;
            }
            input_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let sms_op = laptop.core.sms.send(phone.id, 99, "on my way").await.unwrap();
    let cmd_op = laptop
        .core
        .commands
        .run_remote(phone.id, "lock-screen")
        .await
        .unwrap();

    expect_input(&mut phone_input, 42, 1, true).await;

    // Disconnect before any ack arrives.
    laptop.core.peers.disconnect(phone.id).await.unwrap();

    // The other device lets go of what was held there.
    expect_input(&mut phone_input, 42, 1, false).await;

    // Input must auto-release held keys/buttons.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let s = input_rx.borrow().clone();
            if s.held_keys_by_peer.is_empty() && s.held_buttons_by_peer.is_empty() {
                assert_eq!(s.total_auto_releases, 2);
                return;
            }
            input_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    // Non-idempotent SMS must report OutcomeUnknown (never auto-retry).
    let mut sms_rx = laptop.core.sms.watch();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let s = sms_rx.borrow().clone();
            if let Some(op) = s.pending.iter().find(|o| o.id == sms_op)
                && op.state == OperationState::OutcomeUnknown
            {
                return;
            }
            sms_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    // Non-idempotent remote command must report OutcomeUnknown.
    let mut cmd_rx = laptop.core.commands.watch();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let s = cmd_rx.borrow().clone();
            if let Some(op) = s.runs.iter().find(|o| o.id == cmd_op)
                && op.state == OperationState::OutcomeUnknown
            {
                return;
            }
            cmd_rx.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    laptop.core.shutdown().await;
    phone.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clipboard_sends_over_real_quic_and_never_loops_to_third_peer() {
    let laptop = Node::start(
        0x70,
        "Laptop",
        v2::DeviceKind::Desktop,
        vec![clipboard::advertisement()],
    );
    let phone_a = Node::start(
        0x71,
        "Phone A",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement()],
    );
    let phone_b = Node::start(
        0x72,
        "Phone B",
        v2::DeviceKind::Phone,
        vec![clipboard::advertisement()],
    );

    // Laptop <-> Phone A and Phone A <-> Phone B.
    for (x, y) in [(&laptop, &phone_a), (&phone_a, &phone_b)] {
        x.pair_with(y).await;
        y.pair_with(x).await;
        x.core.peers.connect(y.id).await.unwrap();
        wait_connected(&y.core.peers, x.id).await;
    }

    // Laptop sends clipboard text explicitly to Phone A over real anchor/2 QUIC.
    let (_op, results) = laptop
        .core
        .clipboard
        .send_text("real-quic-clipboard", &[phone_a.id])
        .await
        .unwrap();
    assert_eq!(results, vec![(phone_a.id, OperationState::Sent)]);

    // Phone A must receive it over QUIC and apply it locally.
    let mut rx_a = phone_a.core.clipboard.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if rx_a.borrow().last_applied_text.as_deref() == Some("real-quic-clipboard") {
                return;
            }
            rx_a.changed().await.unwrap();
        }
    })
    .await
    .expect("Phone A should receive clipboard over real QUIC");

    // Phone A must NOT rebroadcast it to Phone B.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(phone_a.core.clipboard.state().outbound_sent_count, 0);
    assert_eq!(phone_b.core.clipboard.state().last_applied_text, None);

    laptop.core.shutdown().await;
    phone_a.core.shutdown().await;
    phone_b.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_transfer_end_to_end_over_in_band_quic_stream() {
    let laptop = Node::start(
        0x80,
        "Laptop",
        v2::DeviceKind::Desktop,
        vec![files::advertisement()],
    );
    let phone = Node::start(
        0x81,
        "Phone",
        v2::DeviceKind::Phone,
        vec![files::advertisement()],
    );

    laptop.pair_with(&phone).await;
    phone.pair_with(&laptop).await;
    laptop.core.peers.connect(phone.id).await.unwrap();
    wait_connected(&phone.core.peers, laptop.id).await;

    // Create a real source file on Laptop and send it over 0-RTT in-band QUIC stream.
    let src_path = laptop.core.files.state().shared_folder.join("notes.txt");
    let payload = b"anchor v2 0-rtt in-band file stream payload!".to_vec();
    std::fs::write(&src_path, &payload).unwrap();

    let ops = laptop
        .core
        .files
        .send_files(phone.id, vec![src_path])
        .await
        .unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(
        laptop.core.files.state().transfers[0].state,
        OperationState::Completed
    );

    // Phone must have verified SHA-256 and atomically published notes.txt.
    let mut phone_rx = phone.core.files.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if phone_rx
                .borrow()
                .transfers
                .iter()
                .any(|t| t.file_name == "notes.txt" && t.state == OperationState::Completed)
            {
                return;
            }
            phone_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("phone should complete inbound file transfer");
    let dest_path = phone.core.files.state().shared_folder.join("notes.txt");
    assert_eq!(std::fs::read(&dest_path).unwrap(), payload);
    assert_eq!(
        phone.core.files.state().transfers[0].state,
        OperationState::Completed
    );

    laptop.core.shutdown().await;
    phone.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_of_any_size_arrive_whole() {
    let laptop = Node::start(0x82, "Laptop", v2::DeviceKind::Desktop, vec![files::advertisement()]);
    let phone = Node::start(0x83, "Phone", v2::DeviceKind::Phone, vec![files::advertisement()]);
    laptop.pair_with(&phone).await;
    phone.pair_with(&laptop).await;
    laptop.core.peers.connect(phone.id).await.unwrap();
    wait_connected(&phone.core.peers, laptop.id).await;

    // Around the size files are read in, and well past what's read ahead.
    const CHUNK: usize = 256 * 1024;
    let sizes = [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 40 * CHUNK + 7];
    let from = laptop.core.files.state().shared_folder;
    let bytes = |size: usize| (0..size).map(|i| (i * 31 + i / 253) as u8).collect::<Vec<_>>();
    let mut paths = vec![from.join("missing.bin")];
    for size in sizes {
        let path = from.join(format!("{size}.bin"));
        std::fs::write(&path, bytes(size)).unwrap();
        paths.push(path);
    }
    laptop.core.files.send_files(phone.id, paths).await.unwrap();

    let state = laptop.core.files.state();
    let failed: Vec<_> = state
        .transfers
        .iter()
        .filter(|t| t.state != OperationState::Completed)
        .map(|t| t.file_name.as_str())
        .collect();
    assert_eq!(failed, ["missing.bin"], "one bad file doesn't stop the rest");

    let mut rx = phone.core.files.watch();
    tokio::time::timeout(Duration::from_secs(20), async {
        while rx
            .borrow()
            .transfers
            .iter()
            .filter(|t| t.state == OperationState::Completed)
            .count()
            < sizes.len()
        {
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("every file arrives");
    let to = phone.core.files.state().shared_folder;
    for size in sizes {
        assert!(std::fs::read(to.join(format!("{size}.bin"))).unwrap() == bytes(size), "{size}");
    }
    laptop.core.shutdown().await;
    phone.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_that_break_their_offer_or_the_limit_are_stopped() {
    const GIB: u64 = 1 << 30;
    let pc = Node::start(0x84, "PC", v2::DeviceKind::Desktop, vec![files::advertisement()]);
    let phone = Node::start(0x85, "Phone", v2::DeviceKind::Phone, vec![files::advertisement()]);
    pc.pair_with(&phone).await;
    phone.pair_with(&pc).await;
    phone.core.peers.connect(pc.id).await.unwrap();
    wait_connected(&pc.core.peers, phone.id).await;
    pc.core.system.update_settings(|s| s.max_receive_gib = 1);

    let (_, session) = phone
        .core
        .peers
        .session_for(pc.id, anchor_sdk::LinkPreference::Fastest)
        .await
        .unwrap()
        .unwrap();
    let mut events = phone.core.peers.subscribe();
    let (_, cap) = session
        .request_capability_open("io.anchor.node", files::CAPABILITY_NAME, files::CAPABILITY_MAJOR)
        .await
        .unwrap();
    let mut record = async |wanted: &str| {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(anchor_sdk::PeerEvent::SessionEvent { event, .. }) = events.recv().await {
                    match event {
                        anchor_sdk::SessionEvent::CapabilityOpened { .. } if wanted.is_empty() => {
                            return Vec::new();
                        }
                        anchor_sdk::SessionEvent::CapabilityRecord { type_url, payload, .. }
                            if type_url == wanted =>
                        {
                            return payload;
                        }
                        _ => {}
                    }
                }
            }
        })
        .await
        .expect("the PC answers")
    };
    record("").await;

    let folder = pc.core.files.state().shared_folder;
    let data = vec![7u8; 300_000];
    let cases = [
        ("over", GIB + 1, "over the 1 GiB limit"),
        ("longer", 200_000, "more data arrived"),
        ("fits", 300_000, ""),
    ];
    let mut transfer = 0u8;
    for (name, offered, problem) in cases {
        for data_first in [false, true] {
            transfer += 1;
            let name = format!("{name}-{data_first}.bin");
            let id = vec![transfer; 16];
            let offer = files::encode_offer(files::FileOffer {
                transfer_id: id.clone(),
                filename: name.clone(),
                mime_type: String::new(),
                byte_length: offered,
                sha256: Sha256::digest(&data).to_vec(),
            });
            if !data_first {
                session.send_record(cap, files::OFFER_TYPE_URL, offer.clone()).await.unwrap();
            }
            let mut stream = session.open_stream(cap, files::CONTENT_STREAM_TYPE_URL).await.unwrap();
            let start = files::encode_content_start(files::FileContentStart {
                transfer_id: id,
                quic_stream_id: stream.stream_id(),
            });
            if data_first {
                stream.send.write_all(&data).await.unwrap();
                tokio::time::sleep(Duration::from_millis(100)).await;
                session.send_record(cap, files::OFFER_TYPE_URL, offer).await.unwrap();
            }
            session.send_record(cap, files::CONTENT_START_TYPE_URL, start).await.unwrap();
            let decision = files::decode_decision(&record(files::DECISION_TYPE_URL).await).unwrap();
            assert_eq!(decision.accepted, offered <= GIB, "{name}");

            if problem.is_empty() {
                if !data_first {
                    stream.send.write_all(&data).await.unwrap();
                }
                stream.send.finish().unwrap();
            } else {
                // The PC stops the stream, so sending can't go on for ever.
                tokio::time::timeout(Duration::from_secs(5), async {
                    while stream.send.write_all(&data).await.is_ok() {}
                })
                .await
                .expect("the PC stops reading");
            }

            let mut rx = pc.core.files.watch();
            let state = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let found = rx.borrow_and_update().transfers.iter().find(|t| t.file_name == name).cloned();
                    match found.map(|t| t.state) {
                        Some(s @ (OperationState::Completed | OperationState::Failed { .. })) => return s,
                        _ => rx.changed().await.unwrap(),
                    }
                }
            })
            .await
            .expect("the transfer ends");
            match state {
                OperationState::Failed { reason } if !problem.is_empty() => {
                    assert!(reason.contains(problem), "{name}: {reason}");
                }
                state => assert!(problem.is_empty() && state == OperationState::Completed, "{name}: {state:?}"),
            }
        }
    }
    let mut left: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["fits-false.bin", "fits-true.bin"], "no partial files stay");

    phone.core.shutdown().await;
    pc.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notifications_and_media_round_trip_over_real_quic() {
    let laptop = Node::start(
        0x90,
        "Laptop",
        v2::DeviceKind::Desktop,
        vec![notifications::advertisement(), media::advertisement()],
    );
    let phone = Node::start(
        0x91,
        "Phone",
        v2::DeviceKind::Phone,
        vec![notifications::advertisement(), media::advertisement()],
    );

    laptop.pair_with(&phone).await;
    phone.pair_with(&laptop).await;
    laptop.core.peers.connect(phone.id).await.unwrap();
    wait_connected(&phone.core.peers, laptop.id).await;

    // Phone sends a NotificationPosted + MediaState to Laptop over anchor/2 QUIC.
    phone
        .core
        .notifications
        .send_posted(laptop.id, "Signal", "Alex", "See you at 7")
        .await
        .unwrap();
    phone
        .core
        .media
        .publish_state(
            laptop.id,
            MediaTrack {
                title: "Midnight City".into(),
                artist: "M83".into(),
                album: "Hurry Up".into(),
                playing: true,
                position_ms: 42_000,
                duration_ms: 243_000,
                updated_at: None,
                artwork_jpeg: Vec::new(),
            },
        )
        .await
        .unwrap();

    // Laptop receives both over QUIC, tagged with Phone's PeerId.
    let mut n_rx = laptop.core.notifications.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if n_rx
                .borrow()
                .iter()
                .any(|n| n.source_peer == phone.id && n.body == "See you at 7")
            {
                return;
            }
            n_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("Laptop should receive notification over QUIC");

    let mut m_rx = laptop.core.media.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if m_rx
                .borrow()
                .remote_by_peer
                .get(&phone.id)
                .is_some_and(|t| {
                    t.title == "Midnight City"
                        && t.playing
                        && t.position_ms == 42_000
                        && t.duration_ms == 243_000
                        && t.updated_at.is_some()
                })
            {
                return;
            }
            m_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("Laptop should receive media state over QUIC");

    laptop.core.shutdown().await;
    phone.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sms_commands_input_and_display_all_round_trip_over_real_quic() {
    let all_caps = || {
        vec![
            screen::advertisement(),
            input::advertisement(),
            sms::advertisement(),
            commands::advertisement(),
        ]
    };
    let laptop = Node::start(0xA0, "Laptop", v2::DeviceKind::Desktop, all_caps());
    let phone = Node::start(0xA1, "Phone", v2::DeviceKind::Phone, all_caps());

    laptop.pair_with(&phone).await;
    phone.pair_with(&laptop).await;
    let session_gen = laptop.core.peers.connect(phone.id).await.unwrap();
    wait_connected(&phone.core.peers, laptop.id).await;

    // 1. SMS over real anchor/2 QUIC -> Phone receives & acks -> Laptop marks Completed.
    let sms_op = laptop
        .core
        .sms
        .send(phone.id, 42, "hello over anchor/2")
        .await
        .unwrap();
    let mut sms_rx = laptop.core.sms.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if sms_rx
                .borrow()
                .pending
                .iter()
                .any(|o| o.id == sms_op && o.state == OperationState::Completed)
            {
                return;
            }
            sms_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("SMS should round-trip and complete over QUIC");
    assert!(
        phone
            .core
            .sms
            .state()
            .incoming_sends
            .iter()
            .any(|(p, _, body)| *p == laptop.id && body == "hello over anchor/2")
    );

    // 2. Commands over real anchor/2 QUIC -> Phone receives & acks -> Laptop marks Completed.
    let cmd_op = laptop
        .core
        .commands
        .run_remote(phone.id, "lock-screen")
        .await
        .unwrap();
    let mut cmd_rx = laptop.core.commands.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if cmd_rx
                .borrow()
                .runs
                .iter()
                .any(|r| r.id == cmd_op && r.state == OperationState::Completed)
            {
                return;
            }
            cmd_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("CommandRun should round-trip and complete over QUIC");
    assert!(
        phone
            .core
            .commands
            .state()
            .incoming_runs
            .iter()
            .any(|(p, cid)| *p == laptop.id && cid == "lock-screen")
    );

    // 3. Input over real anchor/2 QUIC -> Phone receives InputKey + InputPointerButton.
    let mut phone_input = phone.core.input.subscribe_events();
    laptop.core.input.key_down(phone.id, session_gen, 0x04).await;
    laptop.core.input.button_down(phone.id, session_gen, 1).await;
    expect_input(&mut phone_input, 0x04, 1, true).await;

    // 4. Display ScreenStart / ScreenStop over real anchor/2 QUIC.
    let disp_id = laptop
        .core
        .display
        .start_session(
            phone.id,
            DisplayMode::Extend {
                width: 1920,
                height: 1080,
                refresh_mhz: Some(60_000),
            },
        )
        .await
        .unwrap();
    let mut disp_rx = phone.core.display.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if disp_rx.borrow().remote_screen_starts.contains_key(&laptop.id) {
                return;
            }
            disp_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("Phone should receive ScreenStart over QUIC");

    laptop.core.display.stop_session(disp_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if !disp_rx.borrow().remote_screen_starts.contains_key(&laptop.id) {
                return;
            }
            disp_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("Phone should receive ScreenStop over QUIC");

    // 5. Trust store persistence round-trip.
    let trust_file = laptop.core.files.state().shared_folder.join("trusted.txt");
    let trusted = laptop.core.peers.trusted_peers().await.unwrap();
    anchor_core::trust_store::save_trusted_peers(&trust_file, &trusted).unwrap();
    let reloaded = anchor_core::trust_store::load_trusted_peers(&trust_file);
    assert_eq!(reloaded, trusted);

    laptop.core.shutdown().await;
    phone.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_broken_stream_does_not_stop_later_files() {
    let pc = Node::start(0x86, "PC", v2::DeviceKind::Desktop, vec![files::advertisement()]);
    let phone = Node::start(0x87, "Phone", v2::DeviceKind::Phone, vec![files::advertisement()]);
    pc.pair_with(&phone).await;
    phone.pair_with(&pc).await;
    phone.core.peers.connect(pc.id).await.unwrap();
    wait_connected(&pc.core.peers, phone.id).await;
    let file = phone.core.files.state().shared_folder.join("first.bin");
    std::fs::write(&file, "first").unwrap();
    phone.core.files.send_files(pc.id, vec![file.clone()]).await.unwrap();
    assert!(received(&pc, 1).await);

    let (_, session) = phone
        .core
        .peers
        .session_for(pc.id, anchor_sdk::LinkPreference::Fastest)
        .await
        .unwrap()
        .unwrap();
    // Stopped at once, a stream can lose its header.
    let mut broken = 0;
    for cap in 0..10 {
        for _ in 0..20 {
            if let Ok(mut stream) = session.open_stream(cap, files::CONTENT_STREAM_TYPE_URL).await {
                stream.send.reset(0);
                broken += 1;
            }
        }
    }
    assert!(broken > 0);

    phone.core.files.send_files(pc.id, vec![file]).await.unwrap();
    assert!(received(&pc, 2).await);
    phone.core.shutdown().await;
    pc.core.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_arrive_while_another_is_being_sent() {
    let pc = Node::start(0x88, "PC", v2::DeviceKind::Desktop, vec![files::advertisement()]);
    let phone = Node::start(0x89, "Phone", v2::DeviceKind::Phone, vec![files::advertisement()]);
    pc.pair_with(&phone).await;
    phone.pair_with(&pc).await;
    phone.core.peers.connect(pc.id).await.unwrap();
    wait_connected(&pc.core.peers, phone.id).await;

    // Reading a pipe waits until something is written, so this send can't end by itself.
    let pipe = pc.core.files.state().shared_folder.join("pipe");
    let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
    // SAFETY: `name` ends in NUL.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let sending = tokio::spawn({
        let (files, phone, pipe) = (pc.core.files.clone(), phone.id, pipe.clone());
        async move { files.send_files(phone, vec![pipe]).await }
    });
    let mut rx = pc.core.files.watch();
    tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|s| !s.transfers.is_empty()))
        .await
        .expect("the send starts")
        .unwrap();

    let file = phone.core.files.state().shared_folder.join("photo.jpg");
    std::fs::write(&file, "photo").unwrap();
    phone.core.files.send_files(pc.id, vec![file]).await.unwrap();
    let arrived = received(&pc, 1).await;
    let still_sending = !sending.is_finished();
    drop(std::fs::File::options().write(true).open(&pipe).unwrap());
    sending.await.unwrap().unwrap();
    assert!(arrived && still_sending);
    phone.core.shutdown().await;
    pc.core.shutdown().await;
}

/// Whether `count` files arrive in time.
async fn received(node: &Node, count: usize) -> bool {
    let mut rx = node.core.files.watch();
    let all = rx.wait_for(|state| {
        let arrived = |t: &&anchor_core::TransferRecord| {
            t.direction == anchor_core::TransferDirection::Receive && t.state == OperationState::Completed
        };
        state.transfers.iter().filter(arrived).count() == count
    });
    tokio::time::timeout(Duration::from_secs(10), all).await.is_ok()
}
