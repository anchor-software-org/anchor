//! End-to-end real-QUIC integration tests for Instant URL Handoff
//! (`OpenUrl` over `org.anchor.device@1`).

use std::time::Duration;

use anchor_core::{AnchorCore, CoreConfig, EnvironmentCapabilities, VirtualOutputBackend};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerConnectionState, PeerEndpoint,
    PeerId, SHA256_BYTES, SessionIdentity, TrustedPeer, device, v2,
};
use prost::Message;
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
                        capabilities: vec![device::advertisement()],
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
        .record_address(
            b.id,
            PeerEndpoint::Udp(b.core.peers.local_addr()),
            LinkKind::LanWifi,
        )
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
        .record_address(
            a.id,
            PeerEndpoint::Udp(a.core.peers.local_addr()),
            LinkKind::LanWifi,
        )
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn open_url_delivers_valid_https_and_rejects_dangerous_urls_over_quic() {
    let a = TestMachine::start(0xA1, "Desktop A");
    let b = TestMachine::start(0xB2, "Desktop B");
    pair_and_connect(&a, &b).await;

    let mut b_rx = b.core.subscribe_open_url();

    // 1. Sender-side validation rejects dangerous URLs before sending.
    assert!(
        a.core
            .send_open_url(b.id, "file:///etc/passwd".into())
            .await
            .is_err()
    );
    assert!(
        a.core
            .send_open_url(b.id, "javascript:alert(1)".into())
            .await
            .is_err()
    );
    assert!(
        a.core
            .send_open_url(b.id, "https://example.com/$(whoami)".into())
            .await
            .is_err()
    );

    // 2. Valid https:// URL is delivered end-to-end over QUIC.
    let target = "https://example.com/anchor/docs?v=2#handoff";
    a.core
        .send_open_url(b.id, target.into())
        .await
        .expect("send valid https URL");
    let ev = tokio::time::timeout(Duration::from_secs(3), b_rx.recv())
        .await
        .expect("timed out waiting for OpenUrlEvent")
        .expect("recv OpenUrlEvent");
    assert_eq!(ev.peer, a.id);
    assert_eq!(ev.url, target);

    // 3. Receiver-side validation drops raw crafted dangerous payloads sent directly on the wire.
    let (session, cid) = anchor_core::open_peer_capability(
        &a.core.peers,
        b.id,
        device::ENDPOINT_ID,
        device::CAPABILITY_NAME,
        device::CAPABILITY_MAJOR,
    )
    .await
    .expect("open device capability");

    for malicious in ["file:///etc/passwd", "javascript:alert(1)", "intent://evil/#Intent;end"] {
        let raw_payload = device::OpenUrl {
            url: malicious.into(),
        }
        .encode_to_vec();
        session
            .send_record(cid, device::OPEN_URL_TYPE_URL, raw_payload)
            .await
            .expect("send raw malicious record");
    }

    // Follow up with a valid URL so we know the earlier malicious records were processed and dropped.
    let sentinel = "http://localhost:8080/after-malicious";
    a.core
        .send_open_url(b.id, sentinel.into())
        .await
        .expect("send sentinel URL");
    let ev2 = tokio::time::timeout(Duration::from_secs(3), b_rx.recv())
        .await
        .expect("timed out waiting for sentinel OpenUrlEvent")
        .expect("recv sentinel OpenUrlEvent");
    assert_eq!(ev2.peer, a.id);
    assert_eq!(ev2.url, sentinel);

    a.core.shutdown().await;
    b.core.shutdown().await;
}
