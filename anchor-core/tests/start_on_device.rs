//! Asking a phone to start a stream, as `anchor stream` does, over real QUIC.
//!
//! What must hold: a start only succeeds once the phone shows a picture and this PC
//! sends one, a stop only succeeds once nothing is captured, every request ends, and
//! nothing left over from a failed one stops the next from working.

use std::{sync::Arc, time::Duration};

use anchor_core::{
    AnchorCore, CoreConfig, DisplayError, DisplayStreamEvent, EnvironmentCapabilities,
    FrameNumbers, OutputId, OutputInfo, StartOnDeviceError, VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, PeerConnectionState, PeerEndpoint, PeerEvent, PeerId, PeersHandle,
    Session, SessionEvent, SessionIdentity, TrustedPeer,
    screen::{self, ScreenStartOutcome as Outcome, ScreenStartReply, ScreenStartRequest},
    v2,
};
use proptest::prelude::*;
use prost::Message as _;
use tokio::{sync::Mutex, time::timeout};

/// How the phone treats a request to start.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phone {
    /// Starts and shows the picture.
    Works,
    /// Ignores the request, as versions before it existed do.
    Old,
    OldButStartedByItsUser,
    /// Says it got the request, then nothing more.
    Busy,
    Answers(Outcome),
}

const PHONE: PeerId = PeerId([2; 32]);

struct Pair {
    pc: AnchorCore,
    phone: PeersHandle,
    behavior: Arc<Mutex<Phone>>,
    /// What the capture worker holds while it runs, as in the desktop app.
    capture: Arc<Mutex<Option<FrameNumbers>>>,
    captures_work: Arc<Mutex<bool>>,
}

fn identity(byte: u8, name: &str) -> (EndpointConfig, TrustedPeer) {
    let cert = rcgen::generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let identity = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let trusted = TrustedPeer {
        id: PeerId([byte; 32]),
        display_name: name.into(),
        device_kind: 0,
        certificate_fingerprint: identity.certificate_fingerprint().unwrap(),
        server_name: "anchor.local".into(),
    };
    let config = EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity,
        session_identity: SessionIdentity {
            node_id: [byte; 32],
            display_name: name.into(),
            device_kind: 0,
            // Like Android, the phone advertises nothing and opens the capability itself.
            endpoints: if byte == 1 {
                vec![screen::endpoint_advertisement()]
            } else {
                Vec::new()
            },
        },
    };
    (config, trusted)
}

fn output(name: &str) -> OutputInfo {
    OutputInfo {
        id: OutputId(name.into()),
        name: name.into(),
        width: 1920,
        height: 1080,
        refresh_mhz: 60_000,
        is_virtual: false,
    }
}

impl Pair {
    async fn new() -> Self {
        let (pc_config, pc_trust) = identity(1, "PC");
        let (phone_config, phone_trust) = identity(2, "Phone");
        let pc = AnchorCore::start(CoreConfig {
            endpoint: pc_config,
            shared_folder: std::env::current_dir().unwrap(),
            environment: EnvironmentCapabilities::default(),
            output_backend: Box::new(VirtualOutputBackend::default()),
        })
        .unwrap();
        pc.display.set_outputs(vec![output("HDMI-A-1"), output("DP-1")]).await;
        let phone = PeersHandle::start(phone_config).unwrap();
        pc.peers.add_trusted_peer(phone_trust).await.unwrap();
        phone.add_trusted_peer(pc_trust.clone()).await.unwrap();
        let address = PeerEndpoint::Udp(pc.peers.local_addr());
        phone.record_address(pc_trust.id, address, LinkKind::LanWifi).await.unwrap();

        let pair = Self {
            pc,
            phone,
            behavior: Arc::new(Mutex::new(Phone::Works)),
            capture: Arc::default(),
            captures_work: Arc::new(Mutex::new(true)),
        };
        pair.run_capture_worker();
        pair.run_phone();
        pair.connect().await;
        pair
    }

    async fn connect(&self) {
        self.phone.connect(PeerId([1; 32])).await.unwrap();
        while !matches!(
            self.pc.peers.peer(PHONE).unwrap().connection,
            PeerConnectionState::Connected { .. }
        ) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn run_capture_worker(&self) {
        let mut events = self.pc.display.subscribe_stream_events();
        let (capture, works) = (self.capture.clone(), self.captures_work.clone());
        tokio::spawn(async move {
            while let Ok(event) = events.recv().await {
                match event {
                    DisplayStreamEvent::Start { frames, .. } => {
                        let working = *works.lock().await;
                        if working {
                            // Nothing is sent if a newer stream has already taken over.
                            let _ = frames.next_frame();
                        }
                        *capture.lock().await = working.then_some(frames);
                    }
                    DisplayStreamEvent::Stop { .. } => *capture.lock().await = None,
                    DisplayStreamEvent::ForceKeyframe { .. } => {}
                }
            }
        });
    }

    /// Opens the capability after connecting and answers requests.
    fn run_phone(&self) {
        let mut events = self.phone.subscribe();
        let (phone, behavior) = (self.phone.clone(), self.behavior.clone());
        tokio::spawn(async move {
            let mut session: Option<Session> = None;
            let mut capability = 0;
            while let Ok(event) = events.recv().await {
                match event {
                    PeerEvent::Connected { peer, .. } => {
                        // Fails if the connection is already gone again.
                        let Ok(Some((_, connected))) = phone.active_session(peer).await else {
                            continue;
                        };
                        let opened = connected.request_capability_open(
                            screen::ENDPOINT_ID,
                            screen::CAPABILITY_NAME,
                            screen::CAPABILITY_MAJOR,
                        );
                        if let Ok((_, id)) = opened.await {
                            (session, capability) = (Some(connected), id);
                        }
                    }
                    PeerEvent::SessionEvent { event: SessionEvent::CapabilityOpened { .. }, .. } => {
                        let session = session.as_ref().unwrap();
                        let _ = session
                            .request_datagram_flow_open(capability, screen::FRAME_TYPE_URL)
                            .await;
                    }
                    PeerEvent::SessionEvent {
                        event: SessionEvent::CapabilityRecord { type_url, payload, .. },
                        ..
                    } if type_url == screen::START_REQUEST_TYPE_URL => {
                        let id = ScreenStartRequest::decode(&payload[..]).unwrap().request_id;
                        let session = session.as_ref().unwrap();
                        let behavior = *behavior.lock().await;
                        if behavior == Phone::Old {
                            continue;
                        }
                        if behavior == Phone::OldButStartedByItsUser {
                            let start = v2::capabilities::screen::ScreenStart::default();
                            let _ = session
                                .send_record(capability, screen::START_TYPE_URL, start.encode_to_vec())
                                .await;
                            continue;
                        }
                        reply(session, capability, id, Outcome::Received).await;
                        match behavior {
                            Phone::Works => {
                                let start = v2::capabilities::screen::ScreenStart::default();
                                let _ = session
                                    .send_record(capability, screen::START_TYPE_URL, start.encode_to_vec())
                                    .await;
                                reply(session, capability, id, Outcome::Playing).await;
                            }
                            Phone::Answers(outcome) => reply(session, capability, id, outcome).await,
                            Phone::Old | Phone::OldButStartedByItsUser | Phone::Busy => {}
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    async fn behave(&self, phone: Phone) {
        *self.behavior.lock().await = phone;
    }

    async fn start(&self, display: Option<&str>) -> Result<(), StartOnDeviceError> {
        timeout(Duration::from_secs(20), self.pc.display.start_on_device(PHONE, display))
            .await
            .expect("every request must end")
    }

    async fn stop(&self) -> Result<bool, DisplayError> {
        self.pc.display.stop_peer(PHONE).await
    }

    fn shown(&self) -> Option<String> {
        self.pc.display.state().streamed_output(PHONE).map(|o| o.name.clone())
    }

    async fn check_it_still_works(&self) {
        self.behave(Phone::Works).await;
        *self.captures_work.lock().await = true;
        self.start(None).await.unwrap();
        assert!(self.pc.display.is_capturing(PHONE));
        assert_eq!(self.stop().await, Ok(true));
        assert!(!self.pc.display.is_capturing(PHONE));
        assert_eq!(self.shown(), None);
    }
}

async fn reply(session: &Session, capability: u64, request_id: u64, outcome: Outcome) {
    let answer = ScreenStartReply { request_id, outcome: outcome as i32, detail: String::new() };
    let _ = session
        .send_record(capability, screen::START_REPLY_TYPE_URL, answer.encode_to_vec())
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starting_and_stopping_twice_does_no_harm() {
    let pair = Pair::new().await;
    assert_eq!(pair.stop().await, Ok(false), "nothing to stop");
    pair.start(None).await.unwrap();
    pair.start(None).await.unwrap();
    assert_eq!(pair.shown().as_deref(), Some("HDMI-A-1"));
    assert_eq!(pair.stop().await, Ok(true));
    assert_eq!(pair.stop().await, Ok(false));
    pair.check_it_still_works().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_display_can_be_chosen_and_changed() {
    let pair = Pair::new().await;
    let unknown = pair.start(Some("DP-9")).await;
    assert_eq!(unknown, Err(StartOnDeviceError::UnknownOutput("DP-9".into())));
    assert!(!pair.pc.display.is_capturing(PHONE));
    pair.start(Some("dp-1")).await.unwrap();
    assert_eq!(pair.shown().as_deref(), Some("DP-1"));
    pair.start(Some("HDMI-A-1")).await.unwrap();
    assert_eq!(pair.shown().as_deref(), Some("HDMI-A-1"));
    let unknown = pair.start(Some("DP-9")).await;
    assert!(unknown.is_err());
    assert_eq!(pair.shown().as_deref(), Some("HDMI-A-1"), "a mistake keeps the stream");
    pair.stop().await.unwrap();
    pair.start(None).await.unwrap();
    assert_eq!(pair.shown().as_deref(), Some("HDMI-A-1"), "the last one is remembered");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_refusal_is_reported_and_the_next_start_works() {
    let pair = Pair::new().await;
    for (outcome, error) in [
        (Outcome::NeedsTap, StartOnDeviceError::NeedsTap),
        (Outcome::Blocked, StartOnDeviceError::Blocked),
        (Outcome::Stopped, StartOnDeviceError::Stopped),
        (Outcome::NoPicture, StartOnDeviceError::NoPicture),
    ] {
        pair.behave(Phone::Answers(outcome)).await;
        assert_eq!(pair.start(None).await, Err(error));
        assert!(!pair.pc.display.is_capturing(PHONE));
        pair.check_it_still_works().await;
    }
    pair.behave(Phone::Old).await;
    assert_eq!(pair.start(None).await, Err(StartOnDeviceError::NoAnswer));
    pair.check_it_still_works().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_its_user_started_meanwhile_is_left_alone() {
    let pair = Pair::new().await;
    pair.behave(Phone::OldButStartedByItsUser).await;
    assert_eq!(pair.start(None).await, Err(StartOnDeviceError::NoAnswer));
    assert!(pair.shown().is_some());
    pair.check_it_still_works().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picture_the_pc_never_sent_is_not_a_success() {
    let pair = Pair::new().await;
    *pair.captures_work.lock().await = false;
    assert_eq!(pair.start(None).await, Err(StartOnDeviceError::NoPicture));
    assert_eq!(pair.shown(), None, "a failed start leaves nothing streaming");
    pair.check_it_still_works().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_cancels_a_start_and_waits_for_the_capture() {
    let pair = Pair::new().await;
    pair.behave(Phone::Busy).await;
    let stop_soon = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        pair.stop().await
    };
    let (started, stopped) = tokio::join!(pair.start(None), stop_soon);
    assert_eq!(started, Err(StartOnDeviceError::Stopped));
    assert_eq!(stopped, Ok(false));

    // A capture that is slow to end holds up the stop.
    pair.behave(Phone::Works).await;
    pair.start(None).await.unwrap();
    let slow = pair.capture.lock().await.clone();
    let ends_late = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(pair.pc.display.is_capturing(PHONE));
        drop(slow);
    };
    let begun = std::time::Instant::now();
    let (stopped, ()) = tokio::join!(pair.stop(), ends_late);
    assert_eq!(stopped, Ok(true));
    assert!(begun.elapsed() >= Duration::from_millis(300));
    pair.check_it_still_works().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn losing_the_connection_ends_a_start_and_reconnecting_recovers() {
    let pair = Pair::new().await;
    pair.behave(Phone::Busy).await;
    let drop_soon = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        pair.phone.disconnect(PeerId([1; 32])).await.unwrap();
    };
    let (started, ()) = tokio::join!(pair.start(None), drop_soon);
    assert_eq!(started, Err(StartOnDeviceError::Disconnected));
    assert_eq!(pair.start(None).await, Err(StartOnDeviceError::NotConnected));
    assert_eq!(pair.stop().await, Ok(false));
    pair.connect().await;
    pair.check_it_still_works().await;
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Start(Phone, Option<&'static str>),
    Stop,
    StartTwiceAtOnce,
    StopDuringStart,
    Reconnect,
}

fn step() -> impl Strategy<Value = Step> {
    let phone = prop_oneof![
        4 => Just(Phone::Works),
        1 => Just(Phone::Answers(Outcome::NeedsTap)),
        1 => Just(Phone::Answers(Outcome::Failed)),
    ];
    let display = prop_oneof![Just(None), Just(Some("HDMI-A-1")), Just(Some("DP-1"))];
    prop_oneof![
        4 => (phone, display).prop_map(|(phone, display)| Step::Start(phone, display)),
        2 => Just(Step::Stop),
        1 => Just(Step::StartTwiceAtOnce),
        1 => Just(Step::StopDuringStart),
        1 => Just(Step::Reconnect),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn any_order_of_starts_stops_and_reconnects_ends_as_reported(
        steps in prop::collection::vec(step(), 1..10)
    ) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let pair = Pair::new().await;
            for step in steps {
                match step {
                    Step::Start(phone, display) => {
                        let before = pair.shown();
                        pair.behave(phone).await;
                        let started = pair.start(display).await;
                        assert_eq!(started.is_ok(), phone == Phone::Works, "{started:?}");
                        if started.is_ok() {
                            assert!(pair.pc.display.is_capturing(PHONE));
                            assert!(display.is_none() || pair.shown().as_deref() == display);
                        } else {
                            assert_eq!(pair.shown().is_some(), before.is_some());
                        }
                    }
                    Step::Stop => {
                        let before = pair.shown().is_some();
                        assert_eq!(pair.stop().await, Ok(before));
                    }
                    Step::StartTwiceAtOnce => {
                        pair.behave(Phone::Works).await;
                        let (first, second) = tokio::join!(pair.start(None), pair.start(None));
                        assert_eq!((first, second), (Ok(()), Ok(())));
                    }
                    Step::StopDuringStart => {
                        pair.behave(Phone::Busy).await;
                        let stop = async {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            pair.stop().await.unwrap();
                        };
                        let (started, ()) = tokio::join!(pair.start(None), stop);
                        assert_eq!(started, Err(StartOnDeviceError::Stopped));
                    }
                    Step::Reconnect => {
                        pair.phone.disconnect(PeerId([1; 32])).await.unwrap();
                        while pair.pc.display.is_capturing(PHONE) || pair.shown().is_some() {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        pair.connect().await;
                    }
                }
            }
            pair.check_it_still_works().await;
        });
    }
}
