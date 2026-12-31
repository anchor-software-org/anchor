//! What `Session::open_capability` promises, whatever the peer does.

use std::time::{Duration, Instant};

use anchor_sdk::{
    AcceptedSession, AnchorEndpoint, EndpointConfig, EndpointIdentity, NODE_ID_BYTES, Session,
    SessionError, SessionEvent, SessionIdentity, clipboard, v2,
};
use proptest::prelude::*;
use rcgen::generate_simple_self_signed;

const NAME: &str = clipboard::CAPABILITY_NAME;
const MAJOR: u32 = clipboard::CAPABILITY_MAJOR;

fn endpoint(byte: u8, capabilities: Vec<v2::CapabilityAdvertisement>) -> (AnchorEndpoint, [u8; 32]) {
    let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let identity = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fingerprint = identity.certificate_fingerprint().unwrap();
    let endpoint = AnchorEndpoint::bind(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity,
        session_identity: SessionIdentity {
            node_id: [byte; NODE_ID_BYTES],
            display_name: "Node".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            endpoints: vec![v2::EndpointAdvertisement {
                endpoint_id: "io.anchor.node".into(),
                capabilities,
            }],
        },
    })
    .unwrap();
    (endpoint, fingerprint)
}

/// Two connected sessions. The endpoints must stay alive with them.
async fn connected() -> (Session, Session, [AnchorEndpoint; 2]) {
    connected_to(vec![clipboard::advertisement()]).await
}

async fn connected_to(
    offers: Vec<v2::CapabilityAdvertisement>,
) -> (Session, Session, [AnchorEndpoint; 2]) {
    let (a, _) = endpoint(1, vec![clipboard::advertisement()]);
    let (b, fingerprint) = endpoint(2, offers);
    let accepting = b.clone();
    let accepted = tokio::spawn(async move { accepting.accept().await.unwrap().accept().await });
    let ours = a.connect(b.local_addr().unwrap(), "anchor.local", fingerprint).await.unwrap();
    let AcceptedSession::Normal(theirs) = accepted.await.unwrap().unwrap() else {
        panic!("expected a normal session");
    };
    (ours, theirs, [a, b])
}

/// Reads the session and answers the peer's requests, as `PeersHandle` does.
fn read_events(session: &Session) {
    let session = session.clone();
    tokio::spawn(async move {
        while let Ok(event) = session.next_event().await {
            if let SessionEvent::CapabilityOpenRequested {
                request_id, capability_session_id, ..
            } = event
            {
                answer(&session, (request_id, capability_session_id)).await;
            }
        }
    });
}

async fn next_request(peer: &Session) -> (u64, u64) {
    loop {
        if let SessionEvent::CapabilityOpenRequested { request_id, capability_session_id, .. } =
            peer.next_event().await.unwrap()
        {
            return (request_id, capability_session_id);
        }
    }
}

async fn answer(peer: &Session, (request_id, id): (u64, u64)) {
    peer.accept_capability_open(request_id, id, "io.anchor.node", NAME, MAJOR).await.unwrap();
}

#[derive(Clone, Copy, Debug)]
enum Peer {
    Answers,
    Refuses,
    /// And the caller gives up.
    Ignores,
    /// It ignores the request, as the Android app does.
    OpensItself,
}

async fn step(ours: &Session, theirs: &Session, peer: Peer) {
    let mut asking = Box::pin(ours.open_capability(NAME, MAJOR));
    let request = tokio::select! {
        request = next_request(theirs) => request,
        early = &mut asking => panic!("{early:?} before the peer did anything"),
    };
    let opened = match peer {
        Peer::Ignores => {
            drop(asking);
            return;
        }
        Peer::Refuses => {
            let code = v2::ErrorCode::PermissionDenied;
            theirs.reject_request(request.0, code, "no").await.unwrap();
            let refused = asking.await;
            assert!(matches!(refused, Err(SessionError::CapabilityRefused { .. })), "{refused:?}");
            return;
        }
        Peer::Answers => {
            answer(theirs, request).await;
            request.1
        }
        Peer::OpensItself => {
            let (_, id) = theirs.request_capability_open("io.anchor.node", NAME, MAJOR).await.unwrap();
            id
        }
    };
    assert_eq!(asking.await.unwrap(), opened);
    assert_eq!(ours.open_capability(NAME, MAJOR).await.unwrap(), opened, "asked again");
    let text = clipboard::encode_text([1; NODE_ID_BYTES], 1, "copied");
    ours.send_record(opened, clipboard::PUBLISH_TYPE_URL, text).await.unwrap();
    ours.close_capability(opened, v2::ErrorCode::ConnectionClosing).await.unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 32, ..ProptestConfig::default() })]

    #[test]
    fn a_capability_can_be_opened_after_anything(
        mut steps in prop::collection::vec(
            prop::sample::select(vec![Peer::Answers, Peer::Refuses, Peer::Ignores, Peer::OpensItself]),
            0..8,
        ),
    ) {
        steps.push(Peer::Answers);
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let (ours, theirs, _endpoints) = connected().await;
            read_events(&ours);
            for peer in steps {
                step(&ours, &theirs, peer).await;
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callers_share_one_request_and_outlive_whoever_sent_it() {
    let (ours, theirs, _endpoints) = connected().await;
    read_events(&ours);
    let first = ours.clone();
    let first = tokio::spawn(async move { first.open_capability(NAME, MAJOR).await });
    next_request(&theirs).await;
    let second = ours.clone();
    let second = tokio::spawn(async move { second.open_capability(NAME, MAJOR).await });
    let another = tokio::time::timeout(Duration::from_millis(100), next_request(&theirs)).await;
    assert!(another.is_err(), "asked twice");

    first.abort();
    let request = next_request(&theirs).await;
    answer(&theirs, request).await;
    assert_eq!(second.await.unwrap().unwrap(), request.1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn silence_ends_in_a_timeout_and_a_disconnect_ends_it_at_once() {
    let (ours, theirs, _endpoints) = connected().await;
    read_events(&ours);
    let silence = ours.open_capability(NAME, MAJOR).await;
    assert!(matches!(silence, Err(SessionError::CapabilityTimedOut { .. })), "{silence:?}");

    let asked = Instant::now();
    let (lost, ()) = tokio::join!(ours.open_capability(NAME, MAJOR), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        theirs.close(v2::ErrorCode::ConnectionClosing).await;
    });
    assert!(matches!(lost, Err(SessionError::Connection(_))), "{lost:?}");
    assert!(asked.elapsed() < Duration::from_secs(1));
}

/// The Android app offers nothing and opens everything itself soon after connecting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_peer_that_offers_nothing_gets_time_to_open_it() {
    let (ours, theirs, _endpoints) = connected_to(vec![]).await;
    read_events(&ours);
    let (opened, id) = tokio::join!(ours.open_capability(NAME, MAJOR), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        theirs.request_capability_open("io.anchor.node", NAME, MAJOR).await.unwrap().1
    });
    assert_eq!(opened.unwrap(), id);

    let (ours, _theirs, _endpoints) = connected_to(vec![]).await;
    read_events(&ours);
    let never = ours.open_capability(NAME, MAJOR).await;
    assert!(matches!(never, Err(SessionError::CapabilityUnavailable { .. })), "{never:?}");
    let asked = Instant::now();
    assert!(ours.open_capability(NAME, MAJOR).await.is_err());
    assert!(asked.elapsed() < Duration::from_millis(100), "waited again");
}
