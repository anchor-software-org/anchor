//! Property test: the desktop, each phone and the video stream always agree on
//! who is watching what.
//!
//! Two phones and the desktop act in random order over real `anchor/2` QUIC,
//! while monitors come and go and capture fails. After every action:
//!
//! - `DisplayState::viewers()` (what the desktop shows),
//! - the phone's last `ScreenStatus` read against its last output list, and
//! - the last stream started or stopped for that phone
//!
//! must name the same output, and the result must be what the action asked for.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anchor_core::{
    AnchorCore, CoreConfig, DisplayHandle, DisplayMode, DisplaySessionState, DisplayStreamEvent,
    EnvironmentCapabilities, OutputBackend, OutputId, OutputInfo,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerEvent, PeerId, PeersHandle, SHA256_BYTES, Session, SessionEvent, SessionIdentity,
    TrustedPeer, screen, v2,
};
use prost::Message as _;
use proptest::prelude::*;
use rcgen::generate_simple_self_signed;
use tokio::sync::broadcast::error::RecvError;

const MONITORS: [&str; 3] = ["HDMI-A-1", "DP-1", "DP-2"];
const WAIT: Duration = Duration::from_secs(3);

fn monitor(name: &str, is_virtual: bool) -> OutputInfo {
    OutputInfo {
        id: OutputId(name.into()),
        name: name.into(),
        width: 1920,
        height: 1080,
        refresh_mhz: 60_000,
        is_virtual,
    }
}

#[derive(Default)]
struct Backend(AtomicU64);

impl OutputBackend for Backend {
    fn list_outputs(&self) -> Vec<OutputInfo> {
        MONITORS.iter().map(|n| monitor(n, false)).collect()
    }
    fn create_virtual_output(&self, _: u32, _: u32, _: Option<u32>) -> Result<OutputInfo, String> {
        let n = self.0.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(monitor(&format!("HEADLESS-{n}"), true))
    }
    fn remove_virtual_output(&self, _: &OutputId) -> Result<(), String> {
        Ok(())
    }
}

/// `who` is the phone. `at` is a position in the desktop's current output list.
#[derive(Clone, Debug)]
enum Op {
    PhoneStart { who: usize, at: Option<usize> },
    PhoneStartGone { who: usize },
    PhoneStop { who: usize },
    PhonePick { who: usize, at: usize, by_name: bool },
    PhonePickGone { who: usize },
    PhoneReconnect { who: usize },
    PcMirror { who: usize, at: usize },
    PcExtend { who: usize },
    PcStop { who: usize },
    PcRemoveVirtual { at: usize },
    /// Which of `MONITORS` are plugged in.
    Plug { mask: u8 },
    /// Capture sees the watched monitor vanish before the output list does.
    CaptureVanished { who: usize },
    CaptureFailed { who: usize },
}

fn arb_op() -> impl Strategy<Value = Op> {
    let who = 0usize..2;
    let at = 0usize..5;
    prop_oneof![
        4 => (who.clone(), prop::option::of(at.clone())).prop_map(|(who, at)| Op::PhoneStart { who, at }),
        1 => who.clone().prop_map(|who| Op::PhoneStartGone { who }),
        2 => who.clone().prop_map(|who| Op::PhoneStop { who }),
        3 => (who.clone(), at.clone(), any::<bool>())
            .prop_map(|(who, at, by_name)| Op::PhonePick { who, at, by_name }),
        1 => who.clone().prop_map(|who| Op::PhonePickGone { who }),
        1 => who.clone().prop_map(|who| Op::PhoneReconnect { who }),
        3 => (who.clone(), at.clone()).prop_map(|(who, at)| Op::PcMirror { who, at }),
        3 => who.clone().prop_map(|who| Op::PcExtend { who }),
        2 => who.clone().prop_map(|who| Op::PcStop { who }),
        2 => at.prop_map(|at| Op::PcRemoveVirtual { at }),
        3 => (0u8..8).prop_map(|mask| Op::Plug { mask }),
        1 => who.clone().prop_map(|who| Op::CaptureVanished { who }),
        1 => who.prop_map(|who| Op::CaptureFailed { who }),
    ]
}

fn identity(byte: u8) -> (EndpointIdentity, [u8; SHA256_BYTES], [u8; NODE_ID_BYTES]) {
    let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let id = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fp = id.certificate_fingerprint().unwrap();
    (id, fp, [byte; NODE_ID_BYTES])
}

/// What a phone knows from the wire alone.
#[derive(Default)]
struct Screen {
    outputs: Vec<screen::ScreenOutput>,
    /// `Some(output_id)` while the desktop says it is streaming.
    streaming: Option<String>,
}

struct Phone {
    id: PeerId,
    desktop: PeerId,
    peers: PeersHandle,
    session: Session,
    cap: u64,
    screen: Arc<Mutex<Screen>>,
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !ready() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

impl Phone {
    async fn new(desktop: &AnchorCore, d_id: PeerId, d_fp: [u8; SHA256_BYTES], byte: u8) -> Self {
        let (ident, fp, node) = identity(byte);
        let id = PeerId(node);
        let peers = PeersHandle::start(EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: ident,
            session_identity: SessionIdentity {
                node_id: node,
                display_name: "Phone".into(),
                device_kind: v2::DeviceKind::Phone as i32,
                endpoints: vec![],
            },
        })
        .unwrap();
        let trust = |id, fp, kind: v2::DeviceKind| TrustedPeer {
            id,
            display_name: "Peer".into(),
            device_kind: kind as i32,
            certificate_fingerprint: fp,
            server_name: "anchor.local".into(),
        };
        desktop.peers.add_trusted_peer(trust(id, fp, v2::DeviceKind::Phone)).await.unwrap();
        peers.add_trusted_peer(trust(d_id, d_fp, v2::DeviceKind::Desktop)).await.unwrap();
        let addr = PeerEndpoint::Udp(desktop.peers.local_addr());
        peers.record_address(d_id, addr, LinkKind::LanWifi).await.unwrap();

        let screen = Arc::new(Mutex::new(Screen::default()));
        let mut events = peers.subscribe();
        let seen = screen.clone();
        tokio::spawn(async move {
            loop {
                let (type_url, payload) = match events.recv().await {
                    Ok(PeerEvent::SessionEvent {
                        event: SessionEvent::CapabilityRecord { type_url, payload, .. },
                        ..
                    }) => (type_url, payload),
                    Err(RecvError::Closed) => return,
                    Err(RecvError::Lagged(n)) => panic!("test phone missed {n} events"),
                    _ => continue,
                };
                let mut seen = seen.lock().unwrap();
                if type_url == screen::OUTPUT_LIST_TYPE_URL {
                    seen.outputs = v2::capabilities::screen::ScreenOutputList::decode(&payload[..])
                        .unwrap()
                        .outputs;
                } else if type_url == screen::STATUS_TYPE_URL {
                    let st = screen::ScreenStatus::decode(&payload[..]).unwrap();
                    let on = st.state == v2::capabilities::screen::ScreenState::Streaming as i32;
                    seen.streaming = on.then_some(st.output_id);
                }
            }
        });
        let (session, cap) = Self::open(&peers, d_id).await;
        Self { id, desktop: d_id, peers, session, cap, screen }
    }

    /// Connect and open the screen capability and its video flow.
    async fn open(peers: &PeersHandle, desktop: PeerId) -> (Session, u64) {
        let mut events = peers.subscribe();
        peers.connect(desktop).await.unwrap();
        until("phone connected", || {
            peers
                .peer(desktop)
                .is_some_and(|p| matches!(p.connection, PeerConnectionState::Connected { .. }))
        })
        .await;
        let (_, session) = peers.active_session(desktop).await.unwrap().unwrap();
        let (_, cap) = session
            .request_capability_open(
                screen::ENDPOINT_ID,
                screen::CAPABILITY_NAME,
                screen::CAPABILITY_MAJOR,
            )
            .await
            .unwrap();
        let wait = async |events: &mut tokio::sync::broadcast::Receiver<PeerEvent>, flow: bool| {
            tokio::time::timeout(WAIT, async {
                loop {
                    if let Ok(PeerEvent::SessionEvent { event, .. }) = events.recv().await
                        && match event {
                            SessionEvent::CapabilityOpened { .. } => !flow,
                            SessionEvent::DatagramFlowOpened { .. } => flow,
                            _ => false,
                        }
                    {
                        return;
                    }
                }
            })
            .await
            .expect("screen opened");
        };
        wait(&mut events, false).await;
        session.request_datagram_flow_open(cap, screen::FRAME_TYPE_URL).await.unwrap();
        wait(&mut events, true).await;
        (session, cap)
    }

    async fn send(&self, type_url: &str, bytes: Vec<u8>) {
        self.session.send_record(self.cap, type_url, bytes).await.unwrap();
    }
    async fn start(&self, output_id: String) {
        let start = v2::capabilities::screen::ScreenStart { output_id, ..Default::default() };
        self.send(screen::START_TYPE_URL, start.encode_to_vec()).await;
    }
    async fn pick(&self, output_id: String) {
        let pick = v2::capabilities::screen::ScreenSelectOutput { output_id };
        self.send(screen::SELECT_OUTPUT_TYPE_URL, pick.encode_to_vec()).await;
    }

    /// Output the phone believes it is watching.
    fn sees(&self) -> Option<String> {
        let screen = self.screen.lock().unwrap();
        let id = screen.streaming.as_ref()?;
        let found = screen.outputs.iter().find(|o| o.output_id == *id);
        Some(found.map_or_else(|| format!("unknown output {id:?}"), |o| o.display_name.clone()))
    }
    fn listed(&self) -> Vec<String> {
        self.screen.lock().unwrap().outputs.iter().map(|o| o.display_name.clone()).collect()
    }
}

/// Stands in for the capture workers: remembers what each phone is being sent.
#[derive(Default)]
struct Video {
    streams: HashMap<PeerId, (u64, String)>,
    keyframes: HashMap<PeerId, usize>,
}

fn capture(display: DisplayHandle) -> Arc<Mutex<Video>> {
    let video = Arc::new(Mutex::new(Video::default()));
    let (out, mut events) = (video.clone(), display.subscribe_stream_events());
    tokio::spawn(async move {
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                Err(RecvError::Closed) => return,
                Err(RecvError::Lagged(n)) => panic!("test capture missed {n} events"),
            };
            let mut video = out.lock().unwrap();
            match event {
                DisplayStreamEvent::Start { peer, stream_id, output_name, .. } => {
                    video.streams.insert(peer, (stream_id, output_name.clone()));
                    // Like the real worker: allow a new output a moment to appear,
                    // then fail the stream.
                    let display = display.clone();
                    tokio::spawn(async move {
                        for _ in 0..5 {
                            if display.state().outputs.iter().any(|o| o.name == output_name) {
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        display.report_stream_failed(peer, stream_id, output_name, "gone".into());
                    });
                }
                DisplayStreamEvent::Stop { peer } => {
                    video.streams.remove(&peer);
                }
                DisplayStreamEvent::ForceKeyframe { peer } => {
                    *video.keyframes.entry(peer).or_default() += 1;
                }
            }
        }
    });
    video
}

/// What the desktop shows for `peer`. More than one live entry is a bug.
fn desktop_shows(display: &DisplayHandle, peer: PeerId) -> Option<String> {
    let mut live = display
        .state()
        .viewers()
        .into_iter()
        .filter(|v| v.peer == peer && v.state == DisplaySessionState::Live)
        .map(|v| v.output.0);
    let first = live.next();
    match live.next() {
        Some(second) => Some(format!("both {first:?} and {second:?}")),
        None => first,
    }
}

async fn run(ops: Vec<Op>) -> Result<(), TestCaseError> {
    let (ident, d_fp, node) = identity(0x51);
    let d_id = PeerId(node);
    let dir = tempfile::tempdir().unwrap();
    let desktop = AnchorCore::start(CoreConfig {
        endpoint: EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: ident,
            session_identity: SessionIdentity {
                node_id: node,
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
        output_backend: Box::new(Backend::default()),
    })
    .unwrap();
    let display = desktop.display.clone();
    let video = capture(display.clone());
    let mut phones = vec![
        Phone::new(&desktop, d_id, d_fp, 0x52).await,
        Phone::new(&desktop, d_id, d_fp, 0x53).await,
    ];

    let mut history = Vec::new();
    for op in ops {
        let before: Vec<_> = phones.iter().map(|p| desktop_shows(&display, p.id)).collect();
        let outputs = display.state().outputs;
        let name_at = |at: usize| (!outputs.is_empty()).then(|| outputs[at % outputs.len()].name.clone());
        let is_virtual = |n: &Option<String>| n.as_ref().is_some_and(|n| n.starts_with("HEADLESS"));
        // What each phone must be watching afterwards. `None` means no opinion.
        let mut expect: Vec<Option<Option<String>>> = before.iter().cloned().map(Some).collect();
        history.push(format!("{op:?} (was {before:?})"));

        match &op {
            Op::PhoneStart { who, at } => {
                let name = at.and_then(name_at);
                phones[*who].start(name.clone().unwrap_or_default()).await;
                expect[*who] = name.map(Some);
            }
            Op::PhoneStartGone { who } => {
                phones[*who].start("GONE-1".into()).await;
                expect[*who] = Some(None);
            }
            Op::PhoneStop { who } => {
                phones[*who].send(screen::STOP_TYPE_URL, Vec::new()).await;
                expect[*who] = Some(None);
            }
            Op::PhonePick { who, at, by_name } => {
                let Some(name) = name_at(*at) else { continue };
                let id = if *by_name { name.clone() } else { (at % outputs.len()).to_string() };
                phones[*who].pick(id).await;
                if before[*who].is_some() {
                    expect[*who] = Some(Some(name));
                }
            }
            Op::PhonePickGone { who } => phones[*who].pick("GONE-1".into()).await,
            Op::PhoneReconnect { who } => {
                let phone = &mut phones[*who];
                phone.peers.disconnect(phone.desktop).await.unwrap();
                until("desktop noticed the disconnect", || {
                    desktop.peers.peer(phone.id).is_some_and(|p| {
                        !matches!(p.connection, PeerConnectionState::Connected { .. })
                    })
                })
                .await;
                *phone.screen.lock().unwrap() = Screen::default();
                (phone.session, phone.cap) = Phone::open(&phone.peers, phone.desktop).await;
                expect[*who] = Some(None);
            }
            Op::PcMirror { who, at } => {
                let Some(name) = name_at(*at) else { continue };
                let output = OutputId(name.clone());
                display
                    .start_session(phones[*who].id, DisplayMode::Mirror { output })
                    .await
                    .unwrap();
                // Mirroring the phone's own virtual display closes that display.
                expect[*who] = Some(Some(name));
            }
            Op::PcExtend { who } => {
                let mode = DisplayMode::Extend { width: 1280, height: 720, refresh_mhz: None };
                display.start_session(phones[*who].id, mode).await.unwrap();
                let shows = desktop_shows(&display, phones[*who].id);
                prop_assert!(is_virtual(&shows), "extend left the phone on {shows:?}");
                expect[*who] = Some(shows);
            }
            Op::PcStop { who } => {
                display.stop_viewer(phones[*who].id).await.unwrap();
                expect[*who] = Some(None);
            }
            Op::PcRemoveVirtual { at } => {
                let virtuals: Vec<_> = outputs.iter().filter(|o| o.is_virtual).collect();
                if virtuals.is_empty() {
                    continue;
                }
                let id = virtuals[at % virtuals.len()].id.clone();
                for (e, b) in expect.iter_mut().zip(&before) {
                    if b.as_ref() == Some(&id.0) {
                        *e = Some(None);
                    }
                }
                display.remove_virtual_output(id).await.unwrap();
            }
            Op::Plug { mask } => {
                let mut next: Vec<_> = (0..3)
                    .filter(|i| mask & (1 << i) != 0)
                    .map(|i| monitor(MONITORS[i], false))
                    .collect();
                let plugged = !next.is_empty();
                next.extend(outputs.iter().filter(|o| o.is_virtual).cloned());
                for (e, b) in expect.iter_mut().zip(&before) {
                    if b.as_ref().is_some_and(|b| !next.iter().any(|o| o.name == *b)) {
                        *e = None;
                    }
                }
                display.set_outputs(next).await;
                if plugged {
                    until("moved to a remaining monitor", || {
                        phones.iter().zip(&before).all(|(p, b)| {
                            b.is_none() || desktop_shows(&display, p.id).is_some()
                        })
                    })
                    .await;
                }
            }
            Op::CaptureVanished { who } => {
                let Some(gone) = before[*who].clone().filter(|_| !is_virtual(&before[*who])) else {
                    continue;
                };
                let left: Vec<_> = outputs.iter().filter(|o| o.name != gone).cloned().collect();
                let (id, _) = video.lock().unwrap().streams[&phones[*who].id].clone();
                let names = left.iter().map(|o| o.name.clone()).collect();
                display.report_output_vanished(
                    phones[*who].id,
                    id,
                    gone.clone(),
                    "vanished".into(),
                    names,
                );
                display.set_outputs(left).await;
                for (e, b) in expect.iter_mut().zip(&before) {
                    if b.as_ref() == Some(&gone) {
                        *e = None;
                    }
                }
            }
            Op::CaptureFailed { who } => {
                let id = phones[*who].id;
                let Some((stream, name)) = video.lock().unwrap().streams.get(&id).cloned() else {
                    continue;
                };
                display.report_stream_failed(id, stream, name, "failed".into());
                expect[*who] = Some(None);
            }
        }

        // Everything the phones sent is handled once a later request is answered.
        for phone in &phones {
            let count = || video.lock().unwrap().keyframes.get(&phone.id).copied().unwrap_or(0);
            let seen = count();
            phone.send(screen::REQUEST_KEYFRAME_TYPE_URL, Vec::new()).await;
            until("keyframe request handled", || count() > seen).await;
        }

        for (i, phone) in phones.iter().enumerate() {
            let views = || {
                let sent = video.lock().unwrap().streams.get(&phone.id).map(|(_, n)| n.clone());
                (desktop_shows(&display, phone.id), phone.sees(), sent)
            };
            let listed = || display.state().outputs.iter().map(|o| o.name.clone()).collect::<Vec<_>>();
            let agreed = || {
                let (pc, sees, sent) = views();
                pc == sees
                    && pc == sent
                    && expect[i].as_ref().is_none_or(|e| *e == pc)
                    && phone.listed() == listed()
                    && pc.is_none_or(|n| listed().contains(&n))
            };
            let deadline = tokio::time::Instant::now() + Duration::from_millis(700);
            while !agreed() && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let (pc, sees, sent) = views();
            prop_assert!(
                agreed(),
                "phone {i} disagrees\n  desktop shows: {pc:?}\n  phone sees:    {sees:?}\n  \
                 video sent:    {sent:?}\n  expected:      {:?}\n  outputs: {:?}\n  \
                 phone's list: {:?}\nafter:\n  {}",
                expect[i],
                listed(),
                phone.listed(),
                history.join("\n  "),
            );
        }
    }

    for phone in &phones {
        phone.peers.shutdown().await;
    }
    desktop.shutdown().await;
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        // Set PROPTEST_CASES for a longer run.
        cases: std::env::var("PROPTEST_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(48),
        max_shrink_iters: 200,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn desktop_phones_and_video_always_agree(ops in prop::collection::vec(arb_op(), 1..24)) {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(ops))?;
    }
}
