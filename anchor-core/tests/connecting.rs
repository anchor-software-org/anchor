//! What happens to things done on the PC while a phone is still connecting.

use std::{sync::Arc, time::Duration};

use anchor_core::{
    AnchorCore, CoreConfig, DisplayMode, EnvironmentCapabilities, SyncedThemeEntry,
    VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, LinkPreference, NODE_ID_BYTES, PeerEndpoint,
    PeerEvent, PeerId, PeersHandle, SHA256_BYTES, SessionEvent, SessionIdentity, TrustedPeer,
    audio, calls, camera, clipboard, commands, device, files, input, media, notifications, screen,
    sms, v2,
};
use proptest::prelude::*;
use rcgen::generate_simple_self_signed;
use tokio::{sync::broadcast::Receiver, task::JoinSet};

/// Far less than the 3 s after which an unanswered request is given up.
const SOON: Duration = Duration::from_millis(1500);

/// In the order the Android app opens them.
fn capabilities() -> Vec<v2::CapabilityAdvertisement> {
    vec![
        clipboard::advertisement(),
        device::advertisement(),
        notifications::advertisement(),
        input::advertisement(),
        media::advertisement(),
        calls::advertisement(),
        screen::advertisement(),
        camera::advertisement(),
        audio::advertisement(),
        files::advertisement(),
        sms::advertisement(),
        commands::advertisement(),
    ]
}

fn endpoint(
    byte: u8,
    kind: v2::DeviceKind,
    endpoint_id: &str,
    capabilities: Vec<v2::CapabilityAdvertisement>,
) -> (EndpointConfig, [u8; SHA256_BYTES]) {
    let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let identity = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fingerprint = identity.certificate_fingerprint().unwrap();
    let config = EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity,
        session_identity: SessionIdentity {
            node_id: [byte; NODE_ID_BYTES],
            display_name: format!("{kind:?}"),
            device_kind: kind as i32,
            endpoints: vec![v2::EndpointAdvertisement {
                endpoint_id: endpoint_id.into(),
                capabilities,
            }],
        },
    };
    (config, fingerprint)
}

async fn trust(peers: &PeersHandle, other: &PeersHandle, fingerprint: [u8; SHA256_BYTES]) {
    let id = other.local_id();
    peers
        .add_trusted_peer(TrustedPeer {
            id,
            display_name: "Other".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: fingerprint,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    peers
        .record_address(id, PeerEndpoint::Udp(other.local_addr()), LinkKind::LanWifi)
        .await
        .unwrap();
}

async fn start_phone(
    pc: &AnchorCore,
    pc_cert: [u8; SHA256_BYTES],
    byte: u8,
    offers: Vec<v2::CapabilityAdvertisement>,
) -> PeersHandle {
    let (config, cert) = endpoint(byte, v2::DeviceKind::Phone, "io.anchor.phone", offers);
    let phone = PeersHandle::start(config).unwrap();
    trust(&pc.peers, &phone, cert).await;
    trust(&phone, &pc.peers, pc_cert).await;
    phone
}

/// A PC, and a phone that is only the SDK: like the Android app, it opens every capability
/// itself, offers none, and never answers the PC's requests.
struct Pair {
    pc: AnchorCore,
    phone: PeersHandle,
    pc_cert: [u8; SHA256_BYTES],
    dir: tempfile::TempDir,
}

impl Pair {
    async fn new() -> Self {
        Self::with_phone_offering(vec![]).await
    }

    async fn with_phone_offering(offers: Vec<v2::CapabilityAdvertisement>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (config, pc_cert) = endpoint(0xC0, v2::DeviceKind::Desktop, "io.anchor.desktop", capabilities());
        let pc = AnchorCore::start(CoreConfig {
            endpoint: config,
            shared_folder: dir.path().to_path_buf(),
            environment: EnvironmentCapabilities::default(),
            output_backend: Box::new(VirtualOutputBackend::default()),
        })
        .unwrap();
        let phone = start_phone(&pc, pc_cert, 0xC1, offers).await;
        Self { pc, phone, pc_cert, dir }
    }

    async fn connect(&self) {
        self.connect_to(&self.phone).await;
    }

    async fn connect_to(&self, phone: &PeersHandle) {
        self.pc.peers.connect(phone.local_id()).await.unwrap();
        while self.session_with(phone).await.is_none() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// Another connected phone, which never opens anything.
    async fn silent_phone(&self) -> PeersHandle {
        let silent = start_phone(&self.pc, self.pc_cert, 0xC2, vec![]).await;
        self.connect_to(&silent).await;
        silent
    }

    async fn session(&self) -> Option<anchor_sdk::Session> {
        self.session_with(&self.phone).await
    }

    async fn session_with(&self, phone: &PeersHandle) -> Option<anchor_sdk::Session> {
        let pc = self.pc.peers.local_id();
        phone.session_for(pc, LinkPreference::Fastest).await.unwrap().map(|(_, session)| session)
    }

    /// Opens each capability once the one before is open.
    async fn phone_opens_everything(&self, wait: Duration, between: Duration) {
        let mut events = self.phone.subscribe();
        let session = self.session().await.unwrap();
        tokio::time::sleep(wait).await;
        for capability in capabilities() {
            let (_, id) = session
                .request_capability_open("io.anchor.desktop", &capability.name, capability.major)
                .await
                .unwrap();
            let opened = |event: &SessionEvent| {
                matches!(event, SessionEvent::CapabilityOpened { capability_session_id, .. } if *capability_session_id == id)
            };
            wait_for(&mut events, opened, &capability.name).await;
            tokio::time::sleep(between).await;
        }
    }
}

async fn wait_for(events: &mut Receiver<PeerEvent>, wanted: impl Fn(&SessionEvent) -> bool, what: &str) {
    let found = async {
        loop {
            if let PeerEvent::SessionEvent { event, .. } = events.recv().await.unwrap()
                && wanted(&event)
            {
                return;
            }
        }
    };
    tokio::time::timeout(SOON, found).await.unwrap_or_else(|_| panic!("no {what} within {SOON:?}"));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Action {
    Copy,
    Notify,
    Media,
    Call,
    Display,
    File,
    Messages,
    Command,
    Key,
}

use Action::*;
const ACTIONS: [Action; 9] = [Copy, Notify, Media, Call, Display, File, Messages, Command, Key];

impl Action {
    async fn run(self, pair: &Pair) {
        self.run_on(pair, pair.phone.local_id()).await;
    }

    async fn run_on(self, pair: &Pair, phone: PeerId) {
        let pc = &pair.pc;
        match self {
            Copy => assert!(pc.clipboard.on_local_copy("copied", &[phone]).await.unwrap()),
            Notify => pc.notifications.send_posted(phone, "App", "Title", "Body").await.unwrap(),
            Media => pc.media.send_command(phone, v2::capabilities::media::MediaCommandKind::Play).await.unwrap(),
            Call => {
                let answer = calls::CallCommandAction::Answer;
                pc.bluetooth.send_call_command(phone, "1", answer, false, false).await.unwrap();
            }
            Display => {
                let mode = DisplayMode::Extend { width: 1280, height: 720, refresh_mhz: None };
                pc.display.start_session(phone, mode).await.unwrap();
            }
            File => {
                let path = pair.dir.path().join("sent.txt");
                std::fs::write(&path, "file").unwrap();
                // Never answered by this phone, so only the offer matters.
                let _ = tokio::time::timeout(SOON, pc.files.send_files(phone, vec![path])).await;
            }
            Messages => pc.sms.request_conversations(phone).await,
            Command => {
                pc.commands.run_remote(phone, "1").await.unwrap();
            }
            Key => {
                let session = pc.peers.session_for(phone, LinkPreference::Fastest).await.unwrap();
                pc.input.key_down(phone, session.unwrap().0, 4).await;
            }
        }
    }

    fn arrives_as(self) -> &'static str {
        match self {
            Copy => clipboard::PUBLISH_TYPE_URL,
            Notify => notifications::POSTED_TYPE_URL,
            Media => media::COMMAND_TYPE_URL,
            Call => calls::COMMAND_TYPE_URL,
            Display => screen::START_TYPE_URL,
            File => files::OFFER_TYPE_URL,
            Messages => sms::CONVERSATION_LIST_REQUEST_TYPE_URL,
            Command => commands::RUN_TYPE_URL,
            Key => input::KEY_TYPE_URL,
        }
    }

    async fn arrived(self, events: &mut Receiver<PeerEvent>) {
        let wanted = |event: &SessionEvent| {
            matches!(event, SessionEvent::CapabilityRecord { type_url, .. } if type_url == self.arrives_as())
        };
        wait_for(events, wanted, &format!("{self:?}")).await;
    }
}

/// Everything opens and every action arrives soon, whatever the timing.
async fn act_while_connecting(
    actions: Vec<(Action, u64)>,
    wait: u64,
    between: u64,
    phone_offers: bool,
) {
    let offers = if phone_offers { capabilities() } else { vec![] };
    let pair = Arc::new(Pair::with_phone_offering(offers).await);
    pair.connect().await;
    let mut tasks = JoinSet::new();
    for (action, after) in actions {
        let mut events = pair.phone.subscribe();
        let pair = pair.clone();
        tasks.spawn(async move {
            tokio::time::sleep(Duration::from_millis(after)).await;
            tokio::join!(action.run(&pair), action.arrived(&mut events));
        });
    }
    pair.phone_opens_everything(Duration::from_millis(wait), Duration::from_millis(between)).await;
    while let Some(done) = tasks.join_next().await {
        done.unwrap();
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap()
}

/// The PC's request is already waiting when the phone opens its first capability.
#[test]
fn acting_before_the_phone_opens_anything() {
    let lost = runtime().block_on(async {
        let each = ACTIONS.map(|action| (action, tokio::spawn(act_while_connecting(vec![(action, 0)], 60, 0, false))));
        let mut lost = vec![];
        for (action, done) in each {
            if done.await.is_err() {
                lost.push(action);
            }
        }
        lost
    });
    assert_eq!(lost, [], "these got lost or held up the phone");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, max_shrink_iters: 30, ..ProptestConfig::default() })]

    #[test]
    fn acting_at_any_time_while_connecting(
        actions in prop::sample::subsequence(&ACTIONS[..], 1..=ACTIONS.len()),
        after in prop::collection::vec(0u64..120, ACTIONS.len()),
        wait in 0u64..60,
        between in 0u64..8,
        phone_offers: bool,
    ) {
        let actions: Vec<_> = actions.into_iter().zip(after).collect();
        runtime().block_on(act_while_connecting(actions, wait, between, phone_offers));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_copy_can_be_sent_by_copying_it_again() {
    let pair = Pair::new().await;
    let phone = pair.phone.local_id();
    assert!(!pair.pc.clipboard.on_local_copy("copied", &[phone]).await.unwrap());

    pair.connect().await;
    let mut events = pair.phone.subscribe();
    let opening = pair.phone_opens_everything(Duration::ZERO, Duration::ZERO);
    tokio::join!(opening, Copy.run(&pair), Copy.arrived(&mut events));

    assert!(!pair.pc.clipboard.on_local_copy("copied", &[phone]).await.unwrap(), "already sent");
}

/// The same action waits for a phone that never opens anything, and still reaches the other.
async fn act_beside_a_silent_phone(action: Action) {
    let pair = Arc::new(Pair::new().await);
    pair.connect().await;
    pair.phone_opens_everything(Duration::ZERO, Duration::ZERO).await;
    // The PC asks for conversations by itself just after the phone opens them.
    tokio::time::sleep(Duration::from_millis(400)).await;

    let silent = pair.silent_phone().await;
    let (waiting, id) = (pair.clone(), silent.local_id());
    tokio::spawn(async move { action.run_on(&waiting, id).await });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut events = pair.phone.subscribe();
    tokio::join!(action.run(&pair), action.arrived(&mut events));
}

#[test]
fn a_silent_phone_does_not_hold_up_another() {
    let held_up = runtime().block_on(async {
        let each = ACTIONS.map(|action| (action, tokio::spawn(act_beside_a_silent_phone(action))));
        let mut held_up = vec![];
        for (action, done) in each {
            if done.await.is_err() {
                held_up.push(action);
            }
        }
        held_up
    });
    assert_eq!(held_up, [], "these waited for the silent phone");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sending_to_several_phones_does_not_wait_for_a_silent_one() {
    let pair = Pair::new().await;
    pair.connect().await;
    pair.phone_opens_everything(Duration::ZERO, Duration::ZERO).await;
    let silent = pair.silent_phone().await;
    let targets = [silent.local_id(), pair.phone.local_id()];
    let theme = SyncedThemeEntry { id: "a".into(), name: "A".into(), json: "{}".into() };
    pair.pc.themes.set_local_catalog(vec![theme], "a".into());

    let arrive = async |type_url: &str| {
        let mut events = pair.phone.subscribe();
        let wanted = |event: &SessionEvent| {
            matches!(event, SessionEvent::CapabilityRecord { type_url: arrived, .. } if arrived == type_url)
        };
        wait_for(&mut events, wanted, type_url).await;
    };
    let (copied, notified, themed, ..) = tokio::join!(
        pair.pc.clipboard.on_local_copy("copied", &targets),
        pair.pc.notifications.send_posted_to(&targets, "App", "Title", "Body"),
        pair.pc.themes.push_catalog_to_all(),
        arrive(clipboard::PUBLISH_TYPE_URL),
        arrive(notifications::POSTED_TYPE_URL),
        arrive(device::THEME_CATALOG_TYPE_URL),
    );
    assert_eq!((copied, notified, themed), (Ok(true), 1, 1));
}

/// The phone disconnects while the action waits for it, and the action works after reconnecting.
async fn act_again_after_a_disconnect(action: Action) {
    let pair = Arc::new(Pair::new().await);
    pair.connect().await;
    let waiting = pair.clone();
    let waiting = tokio::spawn(async move { action.run(&waiting).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    pair.pc.peers.disconnect(pair.phone.local_id()).await.unwrap();
    // How it ends depends on the action.
    let _ = tokio::time::timeout(SOON, waiting).await.expect("still waiting");

    while pair.session().await.is_some() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    pair.connect().await;
    let mut events = pair.phone.subscribe();
    let opening = pair.phone_opens_everything(Duration::ZERO, Duration::ZERO);
    tokio::join!(opening, action.run(&pair), action.arrived(&mut events));
}

#[test]
fn a_disconnect_while_waiting_leaves_nothing_broken() {
    runtime().block_on(async {
        for (action, done) in
            ACTIONS.map(|action| (action, tokio::spawn(act_again_after_a_disconnect(action))))
        {
            assert!(done.await.is_ok(), "{action:?} doesn't work after reconnecting");
        }
    });
}
