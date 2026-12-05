//! Stateful Property-Based Tests (PBT) for `DisplayHandle` streaming & control
//! interactions over real `anchor/2` QUIC.
//!
//! Enforces the core state-synchronization invariant: after every display
//! control transition (`PhoneStart`, `PhoneStop`, `PhoneSelectOutput`,
//! `PhoneRequestKeyframe`, `DesktopExtend`, `DesktopStopAll`), the phone's
//! observed `ScreenStatus` wire state ALWAYS matches the desktop's true
//! streaming state, and virtual outputs are never leaked.

use std::time::Duration;

use anchor_core::{
    AnchorCore, CoreConfig, DisplayMode, DisplayStreamEvent, EnvironmentCapabilities,
    OutputBackend, OutputId, OutputInfo,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerEvent, PeerId, PeersHandle, SHA256_BYTES, SessionEvent, SessionIdentity, TrustedPeer,
    screen, v2,
};
use prost::Message as _;
use proptest::prelude::*;
use rcgen::generate_simple_self_signed;

struct FixedTwoOutputsBackend {
    next_id: std::sync::atomic::AtomicU64,
}

impl Default for FixedTwoOutputsBackend {
    fn default() -> Self {
        Self {
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }
}

impl OutputBackend for FixedTwoOutputsBackend {
    fn list_outputs(&self) -> Vec<OutputInfo> {
        vec![
            OutputInfo {
                id: OutputId("HDMI-A-1".into()),
                name: "HDMI-A-1".into(),
                width: 1920,
                height: 1080,
                refresh_mhz: 60_000,
                is_virtual: false,
            },
            OutputInfo {
                id: OutputId("DP-1".into()),
                name: "DP-1".into(),
                width: 2560,
                height: 1440,
                refresh_mhz: 60_000,
                is_virtual: false,
            },
        ]
    }

    fn create_virtual_output(
        &self,
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
    ) -> Result<OutputInfo, String> {
        let idx = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
        Ok(())
    }
}

#[derive(Clone, Debug)]
enum DisplayOp {
    PhoneStart,
    PhoneStop,
    PhoneSelectOutput(usize),
    PhoneRequestKeyframe,
    DesktopExtend,
    DesktopStopAll,
}

fn arb_display_op() -> impl Strategy<Value = DisplayOp> {
    prop_oneof![
        3 => Just(DisplayOp::PhoneStart),
        3 => Just(DisplayOp::PhoneStop),
        2 => (0usize..2).prop_map(DisplayOp::PhoneSelectOutput),
        2 => Just(DisplayOp::PhoneRequestKeyframe),
        2 => Just(DisplayOp::DesktopExtend),
        2 => Just(DisplayOp::DesktopStopAll),
    ]
}

fn make_identity(byte: u8) -> (EndpointIdentity, [u8; SHA256_BYTES], [u8; NODE_ID_BYTES]) {
    let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let identity = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fp = identity.certificate_fingerprint().unwrap();
    (identity, fp, [byte; NODE_ID_BYTES])
}

async fn await_phone_status(
    phone_events: &mut tokio::sync::broadcast::Receiver<PeerEvent>,
    expected: v2::capabilities::screen::ScreenState,
) -> v2::capabilities::screen::ScreenState {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::CapabilityRecord {
                        type_url, payload, ..
                    },
                ..
            }) = phone_events.recv().await
                && type_url == screen::STATUS_TYPE_URL
                && let Ok(status) = screen::ScreenStatus::decode(payload.as_slice())
                && status.state == expected as i32
            {
                return expected;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("phone did not receive ScreenStatus({expected:?})"))
}

async fn run_display_sequence(ops: Vec<DisplayOp>) {
    let (d_ident, d_fp, d_node) = make_identity(0x41);
    let (p_ident, p_fp, p_node) = make_identity(0x42);
    let d_id = PeerId(d_node);
    let p_id = PeerId(p_node);
    let dir = tempfile::tempdir().unwrap();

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
                    capabilities: vec![screen::advertisement()],
                }],
            },
        },
        shared_folder: dir.path().to_path_buf(),
        environment: EnvironmentCapabilities::default(),
        output_backend: Box::new(FixedTwoOutputsBackend::default()),
    })
    .unwrap();

    let phone = PeersHandle::start(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity: p_ident,
        session_identity: SessionIdentity {
            node_id: p_node,
            display_name: "Phone".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            endpoints: vec![],
        },
    })
    .unwrap();

    desktop
        .peers
        .add_trusted_peer(TrustedPeer {
            id: p_id,
            display_name: "Phone".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: p_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone
        .add_trusted_peer(TrustedPeer {
            id: d_id,
            display_name: "Desktop".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            certificate_fingerprint: d_fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone
        .record_address(
            d_id,
            PeerEndpoint::Udp(desktop.peers.local_addr()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();

    let mut stream_events = desktop.display.subscribe_stream_events();
    let mut phone_events = phone.subscribe();

    phone.connect(d_id).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if desktop
            .peers
            .peer(p_id)
            .is_some_and(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
            && phone
                .peer(d_id)
                .is_some_and(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let (_, phone_session) = phone.active_session(d_id).await.unwrap().expect("phone connected");
    let (cap_req_id, cap_id) = phone_session
        .request_capability_open(
            screen::ENDPOINT_ID,
            screen::CAPABILITY_NAME,
            screen::CAPABILITY_MAJOR,
        )
        .await
        .expect("open screen capability");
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
                && response_to == cap_req_id
                && capability_session_id == cap_id
            {
                return;
            }
        }
    })
    .await
    .expect("desktop must accept org.anchor.screen capability");

    let (flow_req_id, flow_id) = phone_session
        .request_datagram_flow_open(cap_id, screen::FRAME_TYPE_URL)
        .await
        .expect("open screen datagram flow");
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                event:
                    SessionEvent::DatagramFlowOpened {
                        response_to,
                        flow_id: opened_id,
                    },
                ..
            }) = phone_events.recv().await
                && response_to == flow_req_id
                && opened_id == flow_id
            {
                return;
            }
        }
    })
    .await
    .expect("desktop must accept screen datagram flow");

    let mut phone_state = v2::capabilities::screen::ScreenState::Stopped;
    let mut model_streaming = false;

    for op in ops {
        match op {
            DisplayOp::PhoneStart => {
                let bytes = v2::capabilities::screen::ScreenStart {
                    max_fps: 60,
                    target_bitrate_kbps: 15_000,
                    output_id: String::new(),
                }
                .encode_to_vec();
                phone_session
                    .send_record(cap_id, screen::START_TYPE_URL, bytes)
                    .await
                    .unwrap();
                let ev = tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        if let Ok(DisplayStreamEvent::Start {
                            peer, output_name, ..
                        }) = stream_events.recv().await
                            && peer == p_id
                        {
                            return output_name;
                        }
                    }
                })
                .await
                .expect("PhoneStart must always emit DisplayStreamEvent::Start");
                assert!(!ev.is_empty());
                phone_state = await_phone_status(
                    &mut phone_events,
                    v2::capabilities::screen::ScreenState::Streaming,
                )
                .await;
                model_streaming = true;
            }
            DisplayOp::PhoneStop => {
                let bytes = v2::capabilities::screen::ScreenStop {}.encode_to_vec();
                phone_session
                    .send_record(cap_id, screen::STOP_TYPE_URL, bytes)
                    .await
                    .unwrap();
                tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        if let Ok(DisplayStreamEvent::Stop { peer }) = stream_events.recv().await
                            && peer == p_id
                        {
                            return;
                        }
                    }
                })
                .await
                .expect("PhoneStop must emit DisplayStreamEvent::Stop");
                phone_state = await_phone_status(
                    &mut phone_events,
                    v2::capabilities::screen::ScreenState::Stopped,
                )
                .await;
                let dstate = desktop.display.state();
                assert!(!dstate.remote_screen_starts.contains_key(&p_id));
                assert!(dstate.sessions.iter().all(|s| s.peer != p_id));
                model_streaming = false;
            }
            DisplayOp::PhoneSelectOutput(idx) => {
                let bytes = v2::capabilities::screen::ScreenSelectOutput {
                    output_id: idx.to_string(),
                }
                .encode_to_vec();
                phone_session
                    .send_record(cap_id, screen::SELECT_OUTPUT_TYPE_URL, bytes)
                    .await
                    .unwrap();
                if model_streaming {
                    let expected = if idx == 0 { "HDMI-A-1" } else { "DP-1" };
                    let out = tokio::time::timeout(Duration::from_secs(2), async {
                        loop {
                            if let Ok(DisplayStreamEvent::Start {
                                peer, output_name, ..
                            }) = stream_events.recv().await
                                && peer == p_id
                            {
                                return output_name;
                            }
                        }
                    })
                    .await
                    .expect("PhoneSelectOutput while streaming must retarget stream");
                    assert_eq!(out, expected);
                    phone_state = await_phone_status(
                        &mut phone_events,
                        v2::capabilities::screen::ScreenState::Streaming,
                    )
                    .await;
                } else {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            }
            DisplayOp::PhoneRequestKeyframe => {
                let bytes = v2::capabilities::screen::ScreenRequestKeyframe {}.encode_to_vec();
                phone_session
                    .send_record(cap_id, screen::REQUEST_KEYFRAME_TYPE_URL, bytes)
                    .await
                    .unwrap();
                tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        if let Ok(DisplayStreamEvent::ForceKeyframe { peer }) =
                            stream_events.recv().await
                            && peer == p_id
                        {
                            return;
                        }
                    }
                })
                .await
                .expect("PhoneRequestKeyframe must emit ForceKeyframe");
            }
            DisplayOp::DesktopExtend => {
                let _sid = desktop
                    .display
                    .start_session(
                        p_id,
                        DisplayMode::Extend {
                            width: 1280,
                            height: 720,
                            refresh_mhz: Some(60_000),
                        },
                    )
                    .await
                    .expect("DesktopExtend must succeed while connected");
                tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        if let Ok(DisplayStreamEvent::Start {
                            peer, output_name, ..
                        }) = stream_events.recv().await
                            && peer == p_id
                            && output_name.starts_with("HEADLESS-")
                        {
                            return;
                        }
                    }
                })
                .await
                .expect("DesktopExtend must start streaming on virtual HEADLESS output");
                phone_state = await_phone_status(
                    &mut phone_events,
                    v2::capabilities::screen::ScreenState::Streaming,
                )
                .await;
                model_streaming = true;
            }
            DisplayOp::DesktopStopAll => {
                let ids: Vec<_> = desktop
                    .display
                    .state()
                    .sessions
                    .into_iter()
                    .map(|s| s.id)
                    .collect();
                for id in ids {
                    desktop.display.stop_session(id).await.unwrap();
                    phone_state = await_phone_status(
                        &mut phone_events,
                        v2::capabilities::screen::ScreenState::Stopped,
                    )
                    .await;
                }
                if desktop.display.state().remote_screen_starts.is_empty() {
                    model_streaming = false;
                }
            }
        }

        // Core invariant: phone's observed streaming state MUST match PC state after every transition.
        let expected_phone_state = if model_streaming {
            v2::capabilities::screen::ScreenState::Streaming
        } else {
            v2::capabilities::screen::ScreenState::Stopped
        };
        assert_eq!(
            phone_state, expected_phone_state,
            "phone streaming state diverged from PC state"
        );
    }

    // Final cleanup: PhoneStop must leave zero active sessions and zero virtual outputs.
    let stop_bytes = v2::capabilities::screen::ScreenStop {}.encode_to_vec();
    phone_session
        .send_record(cap_id, screen::STOP_TYPE_URL, stop_bytes)
        .await
        .unwrap();
    let _ = await_phone_status(
        &mut phone_events,
        v2::capabilities::screen::ScreenState::Stopped,
    )
    .await;
    let final_state = desktop.display.state();
    assert!(final_state.sessions.is_empty());
    assert!(final_state.remote_screen_starts.is_empty());
    assert!(
        final_state.outputs.iter().all(|o| !o.is_virtual),
        "all virtual outputs created by Extend must be unplugged after stop"
    );

    phone.shutdown().await;
    desktop.peers.shutdown().await;
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn prop_display_interactions_keep_phone_and_pc_state_in_sync(
        ops in prop::collection::vec(arb_display_op(), 2..=10)
    ) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(run_display_sequence(ops));
    }
}
