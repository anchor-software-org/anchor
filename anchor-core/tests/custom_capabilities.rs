use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use anchor_core::{
    AnchorCore, BoxFuture, CapabilityContext, CapabilityProvider, CapabilityRegistry,
    CapabilityStatus, CoreConfig, EnvironmentCapabilities, SessionKind, VirtualOutputBackend,
    open_peer_capability,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerEvent, PeerId, PeersHandle, SHA256_BYTES, SessionEvent, SessionGen, SessionIdentity,
    TrustedPeer, v2,
};
use prost::Message;
use rcgen::generate_simple_self_signed;
use tokio::sync::Notify;

const CUSTOM_ENDPOINT: &str = "io.anchor.node";
const ECHO_CAP_NAME: &str = "dev.anchor.test.echo";
const ECHO_CAP_MAJOR: u32 = 1;
const ECHO_REQ_TYPE_URL: &str = "type.googleapis.com/dev.anchor.test.echo.v1.EchoRequest";
const ECHO_RESP_TYPE_URL: &str = "type.googleapis.com/dev.anchor.test.echo.v1.EchoResponse";

const RESTRICTED_CAP_NAME: &str = "dev.anchor.test.restricted";
const RESTRICTED_CAP_MAJOR: u32 = 1;
const RESTRICTED_TYPE_URL: &str = "type.googleapis.com/dev.anchor.test.restricted.v1.Ping";

#[derive(Clone, PartialEq, Message)]
struct EchoPayload {
    #[prost(string, tag = "1")]
    text: String,
    #[prost(uint32, tag = "2")]
    seq: u32,
}

struct EchoProvider {
    allow_open: Arc<AtomicBool>,
    closed_count: Arc<AtomicUsize>,
    closed_notify: Arc<Notify>,
}

impl CapabilityProvider for EchoProvider {
    fn advertisement(&self) -> v2::CapabilityAdvertisement {
        v2::CapabilityAdvertisement {
            name: ECHO_CAP_NAME.into(),
            major: ECHO_CAP_MAJOR,
            record_type_urls: vec![ECHO_REQ_TYPE_URL.into(), ECHO_RESP_TYPE_URL.into()],
            supports_datagrams: false,
        }
    }

    fn on_open(
        &self,
        _ctx: CapabilityContext,
    ) -> BoxFuture<'_, Result<(), (v2::ErrorCode, String)>> {
        let allowed = self.allow_open.load(Ordering::SeqCst);
        Box::pin(async move {
            if allowed {
                Ok(())
            } else {
                Err((
                    v2::ErrorCode::PermissionDenied,
                    "echo capability disabled by policy".into(),
                ))
            }
        })
    }

    fn on_record(
        &self,
        ctx: CapabilityContext,
        type_url: String,
        payload: Vec<u8>,
    ) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if type_url != ECHO_REQ_TYPE_URL {
                return;
            }
            let Ok(req) = EchoPayload::decode(payload.as_slice()) else {
                return;
            };
            let reply = EchoPayload {
                text: format!("echo:{}", req.text),
                seq: req.seq + 1,
            };
            let _ = ctx
                .send_record(ECHO_RESP_TYPE_URL, reply.encode_to_vec())
                .await;
        })
    }

    fn on_close(
        &self,
        _peer: PeerId,
        _generation: SessionGen,
        _capability_session_id: u64,
    ) -> BoxFuture<'_, ()> {
        let count = self.closed_count.clone();
        let notify = self.closed_notify.clone();
        Box::pin(async move {
            count.fetch_add(1, Ordering::SeqCst);
            notify.notify_waiters();
        })
    }
}

struct RestrictedProvider;

impl CapabilityProvider for RestrictedProvider {
    fn advertisement(&self) -> v2::CapabilityAdvertisement {
        v2::CapabilityAdvertisement {
            name: RESTRICTED_CAP_NAME.into(),
            major: RESTRICTED_CAP_MAJOR,
            record_type_urls: vec![RESTRICTED_TYPE_URL.into()],
            supports_datagrams: false,
        }
    }

    fn on_open(
        &self,
        _ctx: CapabilityContext,
    ) -> BoxFuture<'_, Result<(), (v2::ErrorCode, String)>> {
        Box::pin(async {
            Err((
                v2::ErrorCode::PermissionDenied,
                "explicit user approval required".into(),
            ))
        })
    }

    fn on_record(
        &self,
        _ctx: CapabilityContext,
        _type_url: String,
        _payload: Vec<u8>,
    ) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct TestNode {
    id: PeerId,
    fp: [u8; SHA256_BYTES],
    name: String,
    kind: v2::DeviceKind,
    core: AnchorCore,
    _dir: tempfile::TempDir,
}

impl TestNode {
    fn start(
        byte: u8,
        name: &str,
        kind: v2::DeviceKind,
        providers: CapabilityRegistry,
    ) -> Self {
        let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
        let identity =
            EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
        let fp = identity.certificate_fingerprint().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let core = AnchorCore::start_with_providers(
            CoreConfig {
                endpoint: EndpointConfig {
                    bind_address: "127.0.0.1:0".parse().unwrap(),
                    identity,
                    session_identity: SessionIdentity {
                        node_id: [byte; NODE_ID_BYTES],
                        display_name: name.into(),
                        device_kind: kind as i32,
                        endpoints: vec![v2::EndpointAdvertisement {
                            endpoint_id: CUSTOM_ENDPOINT.into(),
                            capabilities: Vec::new(),
                        }],
                    },
                },
                shared_folder: dir.path().to_path_buf(),
                environment: EnvironmentCapabilities {
                    session: SessionKind::Headless,
                    screen_capture: CapabilityStatus::unavailable("headless test node"),
                    virtual_displays: CapabilityStatus::unavailable("headless test node"),
                    pointer_input: CapabilityStatus::unavailable("headless test node"),
                    keyboard_input: CapabilityStatus::unavailable("headless test node"),
                    clipboard: CapabilityStatus::unavailable("headless test node"),
                    webcam_sink: CapabilityStatus::unavailable("headless test node"),
                    audio_bridge: CapabilityStatus::unavailable("headless test node"),
                },
                output_backend: Box::new(VirtualOutputBackend::default()),
            },
            Arc::new(anchor_core::NoopBluetoothBackend),
            providers,
        )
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

    async fn pair_with(&self, other: &TestNode) {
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
async fn custom_capability_roundtrip_rejection_and_close_over_mtls_quic() {
    let closed_count = Arc::new(AtomicUsize::new(0));
    let closed_notify = Arc::new(Notify::new());

    let mut registry = CapabilityRegistry::new();
    registry
        .register(EchoProvider {
            allow_open: Arc::new(AtomicBool::new(true)),
            closed_count: closed_count.clone(),
            closed_notify: closed_notify.clone(),
        })
        .unwrap()
        .register(RestrictedProvider)
        .unwrap();

    let hub = TestNode::start(0x41, "CustomHub", v2::DeviceKind::Desktop, registry);
    let client = TestNode::start(
        0x42,
        "ClientPhone",
        v2::DeviceKind::Phone,
        CapabilityRegistry::new(),
    );

    hub.pair_with(&client).await;
    client.pair_with(&hub).await;

    client.core.peers.connect(hub.id).await.unwrap();
    wait_connected(&client.core.peers, hub.id).await;
    wait_connected(&hub.core.peers, client.id).await;

    // 1. Verify custom capabilities were automatically advertised in SessionHello.
    let (_, session) = client
        .core
        .peers
        .session_for(hub.id, anchor_sdk::LinkPreference::Fastest)
        .await
        .unwrap()
        .expect("connected session");
    assert!(
        session
            .peer()
            .find_capability(Some(CUSTOM_ENDPOINT), ECHO_CAP_NAME, ECHO_CAP_MAJOR)
            .is_some(),
        "echo capability should be advertised"
    );
    assert!(
        session
            .peer()
            .find_capability(
                Some(CUSTOM_ENDPOINT),
                RESTRICTED_CAP_NAME,
                RESTRICTED_CAP_MAJOR,
            )
            .is_some(),
        "restricted capability should be advertised"
    );

    // 2. Verify authorization policy rejection returns ProtocolError WITHOUT dropping the QUIC session.
    let denied = open_peer_capability(
        &client.core.peers,
        hub.id,
        CUSTOM_ENDPOINT,
        RESTRICTED_CAP_NAME,
        RESTRICTED_CAP_MAJOR,
    )
    .await;
    let err = denied.err().expect("restricted capability should be rejected");
    assert!(
        err.contains("PermissionDenied") && err.contains("explicit user approval required"),
        "unexpected error: {err}"
    );

    // 3. Session must still be healthy: open the echo capability and exchange typed protobuf records.
    let mut client_events = client.core.peers.subscribe();
    let (session, echo_cid) = open_peer_capability(
        &client.core.peers,
        hub.id,
        CUSTOM_ENDPOINT,
        ECHO_CAP_NAME,
        ECHO_CAP_MAJOR,
    )
    .await
    .expect("echo capability should open after restricted rejection");

    let req = EchoPayload {
        text: "hello-anchor-v2".into(),
        seq: 41,
    };
    session
        .send_record(echo_cid, ECHO_REQ_TYPE_URL, req.encode_to_vec())
        .await
        .unwrap();

    let reply = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(PeerEvent::SessionEvent {
                peer,
                event:
                    SessionEvent::CapabilityRecord {
                        capability_session_id,
                        type_url,
                        payload,
                    },
                ..
            }) = client_events.recv().await
                && peer == hub.id
                && capability_session_id == echo_cid
                && type_url == ECHO_RESP_TYPE_URL
            {
                return EchoPayload::decode(payload.as_slice()).unwrap();
            }
        }
    })
    .await
    .expect("should receive echo response");
    assert_eq!(reply.text, "echo:hello-anchor-v2");
    assert_eq!(reply.seq, 42);

    // 4. Closing the capability notifies the provider's on_close hook.
    session
        .close_capability(echo_cid, v2::ErrorCode::Unspecified)
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while closed_count.load(Ordering::SeqCst) == 0 {
            closed_notify.notified().await;
        }
    })
    .await
    .expect("provider on_close should fire on CapabilityClose");
    assert_eq!(closed_count.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn custom_capability_on_close_fires_on_peer_disconnect() {
    let closed_count = Arc::new(AtomicUsize::new(0));
    let closed_notify = Arc::new(Notify::new());

    let mut registry = CapabilityRegistry::new();
    registry
        .register(EchoProvider {
            allow_open: Arc::new(AtomicBool::new(true)),
            closed_count: closed_count.clone(),
            closed_notify: closed_notify.clone(),
        })
        .unwrap();

    let hub = TestNode::start(0x51, "HubDisconnect", v2::DeviceKind::Desktop, registry);
    let client = TestNode::start(
        0x52,
        "ClientDisconnect",
        v2::DeviceKind::Phone,
        CapabilityRegistry::new(),
    );

    hub.pair_with(&client).await;
    client.pair_with(&hub).await;

    client.core.peers.connect(hub.id).await.unwrap();
    wait_connected(&client.core.peers, hub.id).await;
    wait_connected(&hub.core.peers, client.id).await;

    let (_session, _echo_cid) = open_peer_capability(
        &client.core.peers,
        hub.id,
        CUSTOM_ENDPOINT,
        ECHO_CAP_NAME,
        ECHO_CAP_MAJOR,
    )
    .await
    .unwrap();

    // Abruptly disconnect without explicitly closing the capability first.
    client.core.peers.disconnect(hub.id).await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while closed_count.load(Ordering::SeqCst) == 0 {
            closed_notify.notified().await;
        }
    })
    .await
    .expect("provider on_close should fire on peer disconnect");
    assert_eq!(closed_count.load(Ordering::SeqCst), 1);
}
