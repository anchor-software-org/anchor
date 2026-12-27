//! Behavioral invariant tests for multi-monitor display hotplug, stream failure
//! generation guards, virtual output cleanup on disconnect, and inbound held
//! input auto-release over real `anchor/2` QUIC.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anchor_core::{
    AnchorCore, CaptureMetrics, CoreConfig, DisplayMode, DisplaySessionState, DisplayStreamEvent,
    EnvironmentCapabilities, OutputBackend, OutputId, OutputInfo, PeerInputEvent,
    RemoteInputEvent,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerEvent, PeerId, PeersHandle, SHA256_BYTES, SessionEvent, SessionIdentity, TrustedPeer,
    input, screen, v2,
};
use prost::Message as _;
use rcgen::generate_simple_self_signed;

struct TrackingOutputBackend {
    initial: Vec<OutputInfo>,
    next_id: AtomicUsize,
    removed_count: Arc<AtomicUsize>,
}

impl TrackingOutputBackend {
    fn new(initial: Vec<OutputInfo>, removed_count: Arc<AtomicUsize>) -> Self {
        Self {
            initial,
            next_id: AtomicUsize::new(1),
            removed_count,
        }
    }
}

impl OutputBackend for TrackingOutputBackend {
    fn list_outputs(&self) -> Vec<OutputInfo> {
        self.initial.clone()
    }

    fn create_virtual_output(
        &self,
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
    ) -> Result<OutputInfo, String> {
        let idx = self.next_id.fetch_add(1, Ordering::Relaxed);
        let name = format!("HEADLESS-{idx}");
        Ok(OutputInfo {
            id: OutputId(name.clone()),
            name,
            width,
            height,
            refresh_mhz: refresh_mhz.unwrap_or(60_000),
            is_virtual: true,
        })
    }

    fn remove_virtual_output(&self, _id: &OutputId) -> Result<(), String> {
        self.removed_count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

fn make_identity(byte: u8) -> (EndpointIdentity, [u8; SHA256_BYTES], [u8; NODE_ID_BYTES]) {
    let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let identity = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fp = identity.certificate_fingerprint().unwrap();
    (identity, fp, [byte; NODE_ID_BYTES])
}

fn output_info(name: &str, width: u32, height: u32, is_virtual: bool) -> OutputInfo {
    OutputInfo {
        id: OutputId(name.into()),
        name: name.into(),
        width,
        height,
        refresh_mhz: 60_000,
        is_virtual,
    }
}

async fn connect_phone_with_screen_and_input(
    desktop: &AnchorCore,
    desktop_id: PeerId,
    desktop_fp: [u8; SHA256_BYTES],
    byte: u8,
    name: &str,
) -> (
    PeerId,
    PeersHandle,
    anchor_sdk::Session,
    u64,
    u64,
    tokio::sync::broadcast::Receiver<PeerEvent>,
) {
    let (p_ident, p_fp, p_node) = make_identity(byte);
    let p_id = PeerId(p_node);
    let phone = PeersHandle::start(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity: p_ident,
        session_identity: SessionIdentity {
            node_id: p_node,
            display_name: name.into(),
            device_kind: v2::DeviceKind::Phone as i32,
            endpoints: vec![v2::EndpointAdvertisement {
                endpoint_id: "io.anchor.phone".into(),
                capabilities: vec![screen::advertisement(), input::advertisement()],
            }],
        },
    })
    .unwrap();

    desktop
        .peers
        .add_trusted_peer(TrustedPeer {
            id: p_id,
            display_name: name.into(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: p_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone
        .add_trusted_peer(TrustedPeer {
            id: desktop_id,
            display_name: "Desktop".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            certificate_fingerprint: desktop_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone
        .record_address(
            desktop_id,
            PeerEndpoint::Udp(desktop.peers.local_addr()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();

    let mut phone_events = phone.subscribe();
    phone.connect(desktop_id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if desktop
                .peers
                .peer(p_id)
                .is_some_and(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
                && phone
                    .peer(desktop_id)
                    .is_some_and(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("peer connected");

    let (_, session) = phone.active_session(desktop_id).await.unwrap().unwrap();
    let (screen_req, screen_cid) = session
        .request_capability_open(
            screen::ENDPOINT_ID,
            screen::CAPABILITY_NAME,
            screen::CAPABILITY_MAJOR,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::CapabilityOpened {
                        response_to,
                        capability_session_id,
                    },
                ..
            }) = phone_events.recv().await
                && response_to == screen_req
                && capability_session_id == screen_cid
            {
                return;
            }
        }
    })
    .await
    .unwrap();

    let (flow_req, flow_id) = session
        .request_datagram_flow_open(screen_cid, screen::FRAME_TYPE_URL)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::DatagramFlowOpened {
                        response_to,
                        flow_id: opened,
                    },
                ..
            }) = phone_events.recv().await
                && response_to == flow_req
                && opened == flow_id
            {
                return;
            }
        }
    })
    .await
    .unwrap();

    let (input_req, input_cid) = session
        .request_capability_open(
            input::ENDPOINT_ID,
            input::CAPABILITY_NAME,
            input::CAPABILITY_MAJOR,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::CapabilityOpened {
                        response_to,
                        capability_session_id,
                    },
                ..
            }) = phone_events.recv().await
                && response_to == input_req
                && capability_session_id == input_cid
            {
                return;
            }
        }
    })
    .await
    .unwrap();

    (p_id, phone, session, screen_cid, input_cid, phone_events)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn set_outputs_unplug_moves_only_affected_peer_and_stops_when_none_left() {
    let (d_ident, d_fp, d_node) = make_identity(0xB0);
    let d_id = PeerId(d_node);
    let dir = tempfile::tempdir().unwrap();
    let removed = Arc::new(AtomicUsize::new(0));
    let out1 = output_info("DP-1", 1920, 1080, false);
    let out2 = output_info("HDMI-A-1", 2560, 1440, false);

    let desktop = AnchorCore::start(CoreConfig {
        endpoint: EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: d_ident,
            session_identity: SessionIdentity {
                node_id: d_node,
                display_name: "Desktop".into(),
                device_kind: v2::DeviceKind::Desktop as i32,
                endpoints: vec![v2::EndpointAdvertisement {
                    endpoint_id: "io.anchor.desktop".into(),
                    capabilities: vec![screen::advertisement(), input::advertisement()],
                }],
            },
        },
        shared_folder: dir.path().to_path_buf(),
        environment: EnvironmentCapabilities::default(),
        output_backend: Box::new(TrackingOutputBackend::new(
            vec![out1.clone(), out2.clone()],
            removed,
        )),
    })
    .unwrap();

    let (peer_a, phone_a, _sess_a, _sc_a, _in_a, mut ev_a) =
        connect_phone_with_screen_and_input(&desktop, d_id, d_fp, 0xB1, "Phone A").await;
    let (peer_b, phone_b, _sess_b, _sc_b, _in_b, mut ev_b) =
        connect_phone_with_screen_and_input(&desktop, d_id, d_fp, 0xB2, "Phone B").await;

    let mut stream_events = desktop.display.subscribe_stream_events();

    let sid_a = desktop
        .display
        .start_session(peer_a, DisplayMode::Mirror { output: out1.id.clone() })
        .await
        .unwrap();
    let sid_b = desktop
        .display
        .start_session(peer_b, DisplayMode::Mirror { output: out2.id.clone() })
        .await
        .unwrap();

    // Drain initial Start events
    let mut started_a = false;
    let mut started_b = false;
    tokio::time::timeout(Duration::from_secs(2), async {
        while !(started_a && started_b) {
            if let Ok(DisplayStreamEvent::Start { peer, .. }) = stream_events.recv().await {
                if peer == peer_a {
                    started_a = true;
                } else if peer == peer_b {
                    started_b = true;
                }
            }
        }
    })
    .await
    .unwrap();

    // Unplug HDMI-A-1 (keep DP-1)
    desktop.display.set_outputs(vec![out1.clone()]).await;

    // Peer B must move to DP-1; Peer A must not be restarted
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match stream_events.recv().await {
                Ok(DisplayStreamEvent::Start { peer, output_name, .. }) => {
                    assert_eq!((peer, output_name.as_str()), (peer_b, "DP-1"));
                    return;
                }
                Ok(DisplayStreamEvent::Stop { peer }) => panic!("stopped {peer:?}"),
                _ => {}
            }
        }
    })
    .await
    .expect("peer_b stream must move on unplug");

    // The state follows just after the stream event, so wait for it.
    let state = tokio::time::timeout(
        Duration::from_secs(2),
        desktop
            .display
            .watch()
            .wait_for(|st| st.sessions.iter().any(|s| s.id == sid_b && s.output == out1.id)),
    )
    .await
    .expect("peer_b session must follow its stream")
    .unwrap()
    .clone();
    let sa = state.sessions.iter().find(|s| s.id == sid_a).unwrap();
    let sb = state.sessions.iter().find(|s| s.id == sid_b).unwrap();
    assert_eq!(sa.state, DisplaySessionState::Live);
    assert_eq!(sb.state, DisplaySessionState::Live);
    assert_eq!(sb.output, out1.id);

    // Phone B gets the new list, then hears it is watching DP-1.
    next_record(&mut ev_b, screen::OUTPUT_LIST_TYPE_URL).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let st = next_record(&mut ev_b, screen::STATUS_TYPE_URL).await;
            let st = screen::ScreenStatus::decode(st.as_slice()).unwrap();
            if (st.output_id.as_str(), st.width) == ("0", out1.width) {
                return;
            }
        }
    })
    .await
    .expect("Phone B must learn it now watches DP-1");

    // Phone A must also receive the broadcast OutputList([DP-1])
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::CapabilityRecord {
                        type_url, payload, ..
                    },
                ..
            }) = ev_a.recv().await
                && type_url == screen::OUTPUT_LIST_TYPE_URL
                && let Ok(list) =
                    v2::capabilities::screen::ScreenOutputList::decode(payload.as_slice())
                && list.outputs.len() == 1
                && list.outputs[0].display_name == "DP-1"
            {
                return;
            }
        }
    })
    .await
    .expect("Phone A must receive broadcast OutputList");

    // With no monitor left, both streams stop.
    desktop.display.set_outputs(Vec::new()).await;
    for ev in [&mut ev_a, &mut ev_b] {
        next_record(ev, screen::STOP_TYPE_URL).await;
    }
    assert!(desktop.display.state().sessions.iter().all(|s| {
        s.state == DisplaySessionState::Error("output unplugged".into())
    }));

    phone_a.shutdown().await;
    phone_b.shutdown().await;
    desktop.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_stream_id_failures_and_metrics_are_ignored_and_active_failure_errors_session() {
    let (d_ident, d_fp, d_node) = make_identity(0xC0);
    let d_id = PeerId(d_node);
    let dir = tempfile::tempdir().unwrap();
    let removed = Arc::new(AtomicUsize::new(0));
    let out1 = output_info("DP-1", 1920, 1080, false);

    let desktop = AnchorCore::start(CoreConfig {
        endpoint: EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: d_ident,
            session_identity: SessionIdentity {
                node_id: d_node,
                display_name: "Desktop".into(),
                device_kind: v2::DeviceKind::Desktop as i32,
                endpoints: vec![v2::EndpointAdvertisement {
                    endpoint_id: "io.anchor.desktop".into(),
                    capabilities: vec![screen::advertisement(), input::advertisement()],
                }],
            },
        },
        shared_folder: dir.path().to_path_buf(),
        environment: EnvironmentCapabilities::default(),
        output_backend: Box::new(TrackingOutputBackend::new(vec![out1.clone()], removed)),
    })
    .unwrap();

    let (peer_a, phone_a, _sess_a, _sc_a, _in_a, _ev_a) =
        connect_phone_with_screen_and_input(&desktop, d_id, d_fp, 0xC1, "Phone A").await;

    let mut stream_events = desktop.display.subscribe_stream_events();
    let sid = desktop
        .display
        .start_session(peer_a, DisplayMode::Mirror { output: out1.id.clone() })
        .await
        .unwrap();

    let active_stream_id = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(DisplayStreamEvent::Start {
                peer, stream_id, ..
            }) = stream_events.recv().await
                && peer == peer_a
            {
                return stream_id;
            }
        }
    })
    .await
    .unwrap();

    // Update metrics with active stream_id -> accepted
    desktop.display.update_metrics_for_stream(
        peer_a,
        active_stream_id,
        Some(CaptureMetrics {
            fps: 60,
            avg_frame_ms: 8,
            frame_size_bytes: 12_000,
        }),
    );
    // Stale stream_id metrics/failure -> ignored
    desktop.display.update_metrics_for_stream(
        peer_a,
        active_stream_id.wrapping_add(999),
        None,
    );
    desktop.display.report_stream_failed(
        peer_a,
        active_stream_id.wrapping_add(999),
        "DP-1".into(),
        "stale error".into(),
    );
    tokio::time::sleep(Duration::from_millis(40)).await;
    let st = desktop.display.state();
    let sess = st.sessions.iter().find(|s| s.id == sid).unwrap();
    assert_eq!(sess.state, DisplaySessionState::Live);
    assert!(sess.metrics.is_some());

    // Active stream_id failure -> transitions to Error and stops stream
    desktop.display.report_stream_failed(
        peer_a,
        active_stream_id,
        "DP-1".into(),
        "capture failed".into(),
    );
    let mut watch = desktop.display.watch();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if watch
                .borrow()
                .sessions
                .iter()
                .any(|s| s.id == sid && s.state == DisplaySessionState::Error("capture failed".into()))
            {
                return;
            }
            watch.changed().await.unwrap();
        }
    })
    .await
    .expect("active stream_id failure must mark session Error");

    phone_a.shutdown().await;
    desktop.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disconnect_unplugs_extend_virtual_output_and_auto_releases_inbound_held_input() {
    let (d_ident, d_fp, d_node) = make_identity(0xD0);
    let d_id = PeerId(d_node);
    let dir = tempfile::tempdir().unwrap();
    let removed = Arc::new(AtomicUsize::new(0));
    let out1 = output_info("DP-1", 1920, 1080, false);

    let desktop = AnchorCore::start(CoreConfig {
        endpoint: EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: d_ident,
            session_identity: SessionIdentity {
                node_id: d_node,
                display_name: "Desktop".into(),
                device_kind: v2::DeviceKind::Desktop as i32,
                endpoints: vec![v2::EndpointAdvertisement {
                    endpoint_id: "io.anchor.desktop".into(),
                    capabilities: vec![screen::advertisement(), input::advertisement()],
                }],
            },
        },
        shared_folder: dir.path().to_path_buf(),
        environment: EnvironmentCapabilities::default(),
        output_backend: Box::new(TrackingOutputBackend::new(
            vec![out1.clone()],
            removed.clone(),
        )),
    })
    .unwrap();

    let (peer_a, phone_a, sess_a, _sc_a, input_cid_a, _ev_a) =
        connect_phone_with_screen_and_input(&desktop, d_id, d_fp, 0xD1, "Phone A").await;

    let mut input_events = desktop.input.subscribe_events();

    // Start an Extend virtual output for Phone A
    let sid = desktop
        .display
        .start_session(
            peer_a,
            DisplayMode::Extend {
                width: 1280,
                height: 720,
                refresh_mhz: Some(60_000),
            },
        )
        .await
        .unwrap();
    assert_eq!(desktop.display.state().outputs.len(), 2);

    // Phone A holds HID key 0x04 ('a') + Left button (1) over QUIC
    let key_payload = v2::capabilities::input::InputKey {
        hid_usage: 0x04,
        pressed: true,
    }
    .encode_to_vec();
    let btn_payload = v2::capabilities::input::InputPointerButton {
        button: v2::capabilities::input::PointerButton::Left as i32,
        pressed: true,
    }
    .encode_to_vec();
    sess_a
        .send_record(input_cid_a, input::KEY_TYPE_URL, key_payload)
        .await
        .unwrap();
    sess_a
        .send_record(input_cid_a, input::POINTER_BUTTON_TYPE_URL, btn_payload)
        .await
        .unwrap();

    let mut in_watch = desktop.input.watch();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let st = in_watch.borrow().clone();
            if st
                .inbound_held_keys_by_peer
                .get(&peer_a)
                .is_some_and(|k| k.contains(&0x04))
                && st
                    .inbound_held_buttons_by_peer
                    .get(&peer_a)
                    .is_some_and(|b| b.contains(&(v2::capabilities::input::PointerButton::Left as i32)))
            {
                return;
            }
            in_watch.changed().await.unwrap();
        }
    })
    .await
    .expect("desktop must track inbound held key and button");

    // Abruptly disconnect Phone A
    desktop.peers.disconnect(peer_a).await.unwrap();

    // 1. Virtual output must be unplugged, session marked Disconnected
    let mut disp_watch = desktop.display.watch();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let st = disp_watch.borrow().clone();
            if st.outputs.len() == 1
                && st
                    .sessions
                    .iter()
                    .any(|s| s.id == sid && s.state == DisplaySessionState::Disconnected)
            {
                return;
            }
            disp_watch.changed().await.unwrap();
        }
    })
    .await
    .expect("Extend virtual output must be unplugged on peer disconnect");
    assert_eq!(removed.load(Ordering::Relaxed), 1);

    // 2. Inbound held key and button must be deterministically auto-released
    let mut got_key_up = false;
    let mut got_btn_up = false;
    tokio::time::timeout(Duration::from_secs(2), async {
        while !(got_key_up && got_btn_up) {
            if let Ok(PeerInputEvent { peer, event }) = input_events.recv().await
                && peer == peer_a
            {
                match event {
                    RemoteInputEvent::KeyHid {
                        hid_usage: 0x04,
                        pressed: false,
                    } => got_key_up = true,
                    RemoteInputEvent::PointerButton {
                        button,
                        pressed: false,
                    } if button == v2::capabilities::input::PointerButton::Left as i32 => {
                        got_btn_up = true;
                    }
                    _ => {}
                }
            }
        }
    })
    .await
    .expect("synthetic key-up and button-up must be emitted on disconnect");

    // The state follows just after the events, so wait for it.
    let final_in = tokio::time::timeout(
        Duration::from_secs(2),
        desktop.input.watch().wait_for(|st| st.total_auto_releases == 2),
    )
    .await
    .expect("auto-releases must be recorded")
    .unwrap()
    .clone();
    assert!(final_in.inbound_held_keys_by_peer.is_empty());
    assert!(final_in.inbound_held_buttons_by_peer.is_empty());
    assert_eq!(final_in.total_auto_releases, 2);

    phone_a.shutdown().await;
    desktop.shutdown().await;
}

/// Next record of `type_url` that the phone receives.
async fn next_record(
    events: &mut tokio::sync::broadcast::Receiver<PeerEvent>,
    wanted: &str,
) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event: SessionEvent::CapabilityRecord { type_url, payload, .. },
                ..
            }) = events.recv().await
                && type_url == wanted
            {
                return payload;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("phone never received {wanted}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phone_picks_follow_the_monitor_not_its_position() {
    let (d_ident, d_fp, d_node) = make_identity(0xD0);
    let d_id = PeerId(d_node);
    let dir = tempfile::tempdir().unwrap();
    let removed = Arc::new(AtomicUsize::new(0));
    let dp1 = output_info("DP-1", 1920, 1080, false);
    let dp2 = output_info("DP-2", 2560, 1440, false);
    let desktop = AnchorCore::start(CoreConfig {
        endpoint: EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: d_ident,
            session_identity: SessionIdentity {
                node_id: d_node,
                display_name: "Desktop".into(),
                device_kind: v2::DeviceKind::Desktop as i32,
                endpoints: vec![v2::EndpointAdvertisement {
                    endpoint_id: "io.anchor.desktop".into(),
                    capabilities: vec![screen::advertisement(), input::advertisement()],
                }],
            },
        },
        shared_folder: dir.path().to_path_buf(),
        environment: EnvironmentCapabilities::default(),
        output_backend: Box::new(TrackingOutputBackend::new(vec![dp1.clone(), dp2.clone()], removed.clone())),
    })
    .unwrap();
    let (peer, phone, session, screen_cid, _input, _events) =
        connect_phone_with_screen_and_input(&desktop, d_id, d_fp, 0xD1, "Phone").await;
    let watching = || desktop.display.state().remote_screen_starts.get(&peer).cloned();
    let start = |id: &str| {
        v2::capabilities::screen::ScreenStart {
            output_id: id.into(),
            ..Default::default()
        }
        .encode_to_vec()
    };
    let select = |id: &str| {
        v2::capabilities::screen::ScreenSelectOutput { output_id: id.into() }.encode_to_vec()
    };
    let status = |bytes: Vec<u8>| screen::ScreenStatus::decode(bytes.as_slice()).unwrap();

    // Starting by position (iPad) or by name (Android) reaches the same monitor.
    for id in ["1", "DP-2"] {
        session.send_record(screen_cid, screen::START_TYPE_URL, start(id)).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while watching().as_deref() != Some("DP-2") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("start {id} chose {:?}", watching()));
        if id == "1" {
            session.send_record(screen_cid, screen::STOP_TYPE_URL, Vec::new()).await.unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                while watching().is_some() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        }
    }

    // Unplugging the first monitor moves DP-2 to position 0; the phone is told.
    let mut events_after = phone.subscribe();
    desktop.display.set_outputs(vec![dp2.clone()]).await;
    next_record(&mut events_after, screen::OUTPUT_LIST_TYPE_URL).await;
    let st = status(next_record(&mut events_after, screen::STATUS_TYPE_URL).await);
    assert_eq!((st.output_id.as_str(), st.width), ("0", 2560));
    assert_eq!(watching().as_deref(), Some("DP-2"));

    // Picking monitors that are gone changes nothing and corrects the phone.
    for gone in ["DP-1", "1", ""] {
        let mut events_after = phone.subscribe();
        session
            .send_record(screen_cid, screen::SELECT_OUTPUT_TYPE_URL, select(gone))
            .await
            .unwrap();
        next_record(&mut events_after, screen::OUTPUT_LIST_TYPE_URL).await;
        let st = status(next_record(&mut events_after, screen::STATUS_TYPE_URL).await);
        assert_eq!(st.output_id, "0", "after picking {gone:?}");
        assert_eq!(watching().as_deref(), Some("DP-2"), "after picking {gone:?}");
    }

    // The same stale pick must not tear down a virtual display in use.
    let mut events_after = phone.subscribe();
    desktop
        .display
        .start_session(peer, DisplayMode::Extend { width: 1280, height: 720, refresh_mhz: None })
        .await
        .unwrap();
    while status(next_record(&mut events_after, screen::STATUS_TYPE_URL).await).output_id != "1" {}
    session
        .send_record(screen_cid, screen::SELECT_OUTPUT_TYPE_URL, select("DP-1"))
        .await
        .unwrap();
    next_record(&mut events_after, screen::OUTPUT_LIST_TYPE_URL).await;
    let st = status(next_record(&mut events_after, screen::STATUS_TYPE_URL).await);
    assert_eq!(st.output_id, "1", "phone must still be on its virtual display");
    assert_eq!(removed.load(Ordering::Relaxed), 0);
    assert!(desktop.display.state().sessions.iter().any(|s| {
        matches!(s.mode, DisplayMode::Extend { .. }) && s.state == DisplaySessionState::Live
    }));

    // A second screen that disappears stops; it does not start mirroring.
    let mut events_after = phone.subscribe();
    desktop.display.set_outputs(vec![dp1.clone(), dp2.clone()]).await;
    next_record(&mut events_after, screen::STOP_TYPE_URL).await;
    assert!(watching().is_none());

    // Capture noticing first moves the phone, but only to what capture can see.
    let mut streams = desktop.display.subscribe_stream_events();
    session.send_record(screen_cid, screen::START_TYPE_URL, start("DP-1")).await.unwrap();
    let mut wanted = "DP-1";
    for remaining in [vec!["DP-2".to_string()], Vec::new()] {
        let id = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(DisplayStreamEvent::Start { stream_id, output_name, .. }) =
                    streams.recv().await
                {
                    assert_eq!(output_name, wanted);
                    return stream_id;
                }
            }
        })
        .await
        .expect("stream start");
        desktop.display.report_output_vanished(
            peer,
            id,
            wanted.into(),
            "unplugged".into(),
            remaining,
        );
        wanted = "DP-2";
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while watching().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("nothing left to watch");

    phone.shutdown().await;
    desktop.shutdown().await;
}
