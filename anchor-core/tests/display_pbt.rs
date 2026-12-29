//! Stateful Property-Based Tests (PBT) for `DisplayHandle` streaming & control
//! interactions over real `anchor/2` QUIC.
//!
//! Enforces the core state-synchronization invariant: after every display
//! control transition (`PhoneStart`, `PhoneStop`, `PhoneSelectOutput`,
//! `PhoneRequestKeyframe`, `DesktopExtend`, `DesktopStopAll`), the phone's
//! observed `ScreenStatus` wire state ALWAYS matches the desktop's true
//! streaming state, and virtual outputs are never leaked.
//!
//! After every transition that streams, real frames are also sent over the
//! connection, to check the phone would show them.

use std::time::Duration;

use anchor_core::{
    AnchorCore, CoreConfig, DisplayMode, DisplayStreamEvent, EnvironmentCapabilities,
    FrameNumbers, OutputBackend, OutputId, OutputInfo, StreamQuality,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerEvent, PeerId, PeersHandle, SHA256_BYTES, Session, SessionEvent, SessionIdentity,
    TrustedPeer, screen, v2,
    video_frame::{FLAG_KEYFRAME, FRAME_KIND_SCREEN, FrameHeader, fragment_frame_with_parity},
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
    DesktopMirror(usize),
    /// "Stream" on a virtual display that isn't streaming.
    DesktopStreamVirtual,
    DesktopStopAll,
    DesktopRemoveVirtual,
}

fn arb_display_op() -> impl Strategy<Value = DisplayOp> {
    prop_oneof![
        3 => Just(DisplayOp::PhoneStart),
        3 => Just(DisplayOp::PhoneStop),
        2 => (0usize..2).prop_map(DisplayOp::PhoneSelectOutput),
        2 => Just(DisplayOp::PhoneRequestKeyframe),
        2 => Just(DisplayOp::DesktopExtend),
        2 => (0usize..2).prop_map(DisplayOp::DesktopMirror),
        2 => Just(DisplayOp::DesktopStreamVirtual),
        2 => Just(DisplayOp::DesktopStopAll),
        1 => Just(DisplayOp::DesktopRemoveVirtual),
    ]
}

const OUTPUTS: [&str; 2] = ["HDMI-A-1", "DP-1"];

/// The phone's side of a screen flow. Like the Android and iOS apps, it drops
/// any frame numbered at or below the last one it showed.
struct PhoneScreen {
    session: Session,
    capability_id: u64,
    flow_id: u64,
    last_shown: u64,
    stream: Option<FrameNumbers>,
    /// The quality the phone last asked for.
    quality: StreamQuality,
}

impl PhoneScreen {
    /// Send frames as the capture worker does and check that the phone shows
    /// them all, and that they come from `expected_output`.
    async fn expect_picture(&mut self, start: DisplayStreamEvent, expected_output: &str) {
        let DisplayStreamEvent::Start {
            output_name,
            session,
            cap_session_id,
            flow_id,
            frames,
            quality,
            ..
        } = start
        else {
            panic!("not a stream start");
        };
        assert_eq!(output_name, expected_output);
        assert_eq!(quality, self.quality);
        if let Some(old) = self.stream.replace(frames.clone()) {
            assert_eq!(old.next_frame(), None, "the old stream must stop sending");
        }
        for frame in 0..3 {
            let flags = if frame == 0 { FLAG_KEYFRAME } else { 0 };
            let number = frames.next_frame().expect("the new stream can send");
            let packets = fragment_frame_with_parity(
                FRAME_KIND_SCREEN,
                flags,
                cap_session_id,
                flow_id,
                number,
                frame,
                1,
                output_name.as_bytes(),
            )
            .unwrap();
            session.send_datagrams(&packets).unwrap();
        }
        for _ in 0..3 {
            let picture = tokio::time::timeout(Duration::from_secs(2), self.next_picture())
                .await
                .unwrap_or_else(|_| panic!("the phone is frozen after switching to {expected_output}"));
            assert_eq!(picture, expected_output.as_bytes());
        }
    }

    async fn next_picture(&mut self) -> Vec<u8> {
        loop {
            let datagram = self.session.recv_datagram_for_flow(self.flow_id).await.unwrap();
            let (header, payload) = FrameHeader::decode(&datagram).unwrap();
            if header.kind != FRAME_KIND_SCREEN || header.sequence <= self.last_shown {
                continue;
            }
            assert_eq!(header.capability_session_id, self.capability_id);
            self.last_shown = header.sequence;
            return payload.to_vec();
        }
    }
}

/// The next stream start, skipping any stops before it.
async fn next_start(
    events: &mut tokio::sync::broadcast::Receiver<DisplayStreamEvent>,
) -> DisplayStreamEvent {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let event = events.recv().await.unwrap();
            if matches!(event, DisplayStreamEvent::Start { .. }) {
                return event;
            }
        }
    })
    .await
    .expect("the desktop must start a stream")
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
    // The output the phone picked, used when it starts a stream itself.
    let mut selected = OUTPUTS[0].to_string();
    let mut phone_screen = PhoneScreen {
        session: phone_session.clone(),
        capability_id: cap_id,
        flow_id,
        last_shown: 0,
        stream: None,
        quality: StreamQuality::default(),
    };

    for op in ops {
        match op {
            DisplayOp::PhoneStart => {
                phone_screen.quality = StreamQuality {
                    fps: 30,
                    bitrate_kbps: 4_000,
                };
                let bytes = v2::capabilities::screen::ScreenStart {
                    max_fps: 30,
                    target_bitrate_kbps: 4_000,
                    output_id: String::new(),
                }
                .encode_to_vec();
                phone_session
                    .send_record(cap_id, screen::START_TYPE_URL, bytes)
                    .await
                    .unwrap();
                let start = next_start(&mut stream_events).await;
                phone_screen.expect_picture(start, &selected).await;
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
                selected = OUTPUTS[idx].to_string();
                if model_streaming {
                    let start = next_start(&mut stream_events).await;
                    phone_screen.expect_picture(start, OUTPUTS[idx]).await;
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
                let virtual_output = desktop
                    .display
                    .state()
                    .sessions
                    .iter()
                    .find(|s| s.peer == p_id)
                    .map(|s| s.output.0.clone())
                    .unwrap();
                assert!(virtual_output.starts_with("HEADLESS-"));
                let start = next_start(&mut stream_events).await;
                phone_screen.expect_picture(start, &virtual_output).await;
                phone_state = await_phone_status(
                    &mut phone_events,
                    v2::capabilities::screen::ScreenState::Streaming,
                )
                .await;
                model_streaming = true;
            }
            DisplayOp::DesktopMirror(idx) => {
                let output = OutputId(OUTPUTS[idx].into());
                desktop
                    .display
                    .start_session(p_id, DisplayMode::Mirror { output })
                    .await
                    .unwrap();
                let start = next_start(&mut stream_events).await;
                phone_screen.expect_picture(start, OUTPUTS[idx]).await;
                phone_state = await_phone_status(
                    &mut phone_events,
                    v2::capabilities::screen::ScreenState::Streaming,
                )
                .await;
                model_streaming = true;
            }
            DisplayOp::DesktopStreamVirtual => {
                let state = desktop.display.state();
                let idle = state
                    .outputs
                    .iter()
                    .find(|o| o.is_virtual && state.sessions.iter().all(|s| s.output != o.id));
                if let Some(output) = idle {
                    let mode = DisplayMode::Mirror {
                        output: output.id.clone(),
                    };
                    desktop.display.start_session(p_id, mode).await.unwrap();
                    let start = next_start(&mut stream_events).await;
                    phone_screen.expect_picture(start, &output.name).await;
                    phone_state = await_phone_status(
                        &mut phone_events,
                        v2::capabilities::screen::ScreenState::Streaming,
                    )
                    .await;
                    model_streaming = true;
                }
            }
            DisplayOp::DesktopRemoveVirtual => {
                let state = desktop.display.state();
                if let Some(output) = state.outputs.iter().find(|o| o.is_virtual) {
                    let was_live = state.sessions.iter().any(|s| s.output == output.id);
                    desktop
                        .display
                        .remove_virtual_output(output.id.clone())
                        .await
                        .unwrap();
                    if was_live {
                        phone_state = await_phone_status(
                            &mut phone_events,
                            v2::capabilities::screen::ScreenState::Stopped,
                        )
                        .await;
                        model_streaming = false;
                    }
                }
                let state = desktop.display.state();
                assert!(state.outputs.iter().all(|o| !o.is_virtual));
            }
            DisplayOp::DesktopStopAll => {
                let outputs = desktop.display.state().outputs;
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
                assert_eq!(
                    desktop.display.state().outputs,
                    outputs,
                    "stopping a stream must keep its display"
                );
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
        let outputs = desktop.display.state().outputs;
        assert!(
            outputs.iter().filter(|o| o.is_virtual).count() <= 1,
            "one phone must never pile up virtual outputs"
        );
    }

    // Final cleanup: PhoneStop must leave no sessions, and Remove no virtual outputs.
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
    for output in desktop.display.state().outputs {
        if output.is_virtual {
            desktop.display.remove_virtual_output(output.id).await.unwrap();
        }
    }
    let final_state = desktop.display.state();
    assert!(final_state.sessions.is_empty());
    assert!(final_state.remote_screen_starts.is_empty());
    assert!(
        final_state.outputs.iter().all(|o| !o.is_virtual),
        "all virtual outputs must be unplugged after Remove"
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

/// The ways a person switches or restarts a stream without reconnecting.
mod keeps_showing_the_picture {
    use super::{DisplayOp::*, run_display_sequence};

    macro_rules! paths {
        ($($name:ident: $($op:expr),+;)+) => {$(
            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn $name() {
                run_display_sequence(vec![$($op),+]).await;
            }
        )+};
    }

    paths! {
        mirror_then_extend: DesktopMirror(0), DesktopExtend;
        extend_then_mirror: DesktopExtend, DesktopMirror(0);
        extend_twice: DesktopExtend, DesktopExtend;
        mirror_one_screen_then_another: DesktopMirror(0), DesktopMirror(1);
        extend_stop_extend: DesktopExtend, DesktopStopAll, DesktopExtend;
        extend_stop_stream: DesktopExtend, DesktopStopAll, DesktopStreamVirtual;
        extend_remove_extend: DesktopExtend, DesktopRemoveVirtual, DesktopExtend;
        extend_stop_remove_mirror: DesktopExtend, DesktopStopAll, DesktopRemoveVirtual, DesktopMirror(0);
        mirror_stop_mirror: DesktopMirror(0), DesktopStopAll, DesktopMirror(0);
        phone_starts_then_pc_extends: PhoneStart, DesktopExtend;
        phone_starts_stops_starts: PhoneStart, PhoneStop, PhoneStart;
        phone_picks_another_screen: PhoneStart, PhoneSelectOutput(1), PhoneSelectOutput(0);
        phone_picks_a_screen_while_extended: DesktopExtend, PhoneSelectOutput(1);
        phone_stops_pc_stream_then_pc_extends: DesktopMirror(0), PhoneStop, DesktopExtend;
        keyframe_requested_between_switches: DesktopMirror(0), PhoneRequestKeyframe, DesktopExtend, PhoneRequestKeyframe, DesktopMirror(1);
    }
}
