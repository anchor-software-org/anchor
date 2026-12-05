use std::net::SocketAddr;

use anchor_sdk::{
    AcceptedSession, AnchorEndpoint, EndpointConfig, EndpointIdentity, NODE_ID_BYTES,
    PairingOutcome, SHA256_BYTES, SessionError, SessionEvent, SessionIdentity, clipboard, files,
    pairing, screen, v2,
};
use bytes::Bytes;
use rcgen::generate_simple_self_signed;

fn make_endpoint(
    name: &str,
    node_byte: u8,
    device_kind: v2::DeviceKind,
) -> (AnchorEndpoint, [u8; SHA256_BYTES], SocketAddr) {
    let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let identity = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fingerprint = identity.certificate_fingerprint().unwrap();
    let session_identity = SessionIdentity {
        node_id: [node_byte; NODE_ID_BYTES],
        display_name: name.into(),
        device_kind: device_kind as i32,
        endpoints: vec![v2::EndpointAdvertisement {
            endpoint_id: "io.anchor.node".into(),
            capabilities: vec![
                clipboard::advertisement(),
                files::advertisement(),
                screen::advertisement(),
            ],
        }],
    };
    let endpoint = AnchorEndpoint::bind(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity,
        session_identity,
    })
    .unwrap();
    let addr = endpoint.local_addr().unwrap();
    (endpoint, fingerprint, addr)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn symmetric_endpoints_dial_accept_open_capabilities_and_stream_in_band() {
    let (ep_a, fp_a, _addr_a) = make_endpoint("Laptop A", 0xAA, v2::DeviceKind::Desktop);
    let (ep_b, fp_b, addr_b) = make_endpoint("Phone B", 0xBB, v2::DeviceKind::Phone);

    let accept_task = tokio::spawn(async move {
        let incoming = ep_b.accept().await.expect("incoming connection");
        let AcceptedSession::Normal(session_b) = incoming.accept().await.unwrap() else {
            panic!("expected normal session");
        };
        assert_eq!(session_b.peer_certificate_fingerprint(), Some(fp_a));
        assert_eq!(session_b.peer().node_id, [0xAA; NODE_ID_BYTES]);
        assert_eq!(session_b.peer().display_name, "Laptop A");

        // Approve Initiator's files capability open (odd session ID = 1)
        let SessionEvent::CapabilityOpenRequested {
            request_id,
            capability_session_id,
            endpoint_id,
            capability_name,
            capability_major,
        } = session_b.next_event().await.unwrap()
        else {
            panic!("expected CapabilityOpenRequested");
        };
        assert_eq!(capability_session_id % 2, 1);
        session_b
            .accept_capability_open(
                request_id,
                capability_session_id,
                &endpoint_id,
                &capability_name,
                capability_major,
            )
            .await
            .unwrap();

        // Responder opens clipboard capability back to Initiator (even session ID = 2)
        let (_req_b, cap_b) = session_b
            .request_capability_open(
                "io.anchor.node",
                clipboard::CAPABILITY_NAME,
                clipboard::CAPABILITY_MAJOR,
            )
            .await
            .unwrap();
        assert_eq!(cap_b % 2, 0);
        let SessionEvent::CapabilityOpened {
            capability_session_id: opened_b,
            ..
        } = session_b.next_event().await.unwrap()
        else {
            panic!("expected CapabilityOpened for responder");
        };
        assert_eq!(opened_b, cap_b);

        // Send a typed clipboard record from Responder -> Initiator
        session_b
            .send_record(
                cap_b,
                clipboard::PUBLISH_TYPE_URL,
                clipboard::encode_text([0xBB; NODE_ID_BYTES], 1, "from-phone-b"),
            )
            .await
            .unwrap();

        // Accept the 0-RTT in-band data stream opened by Initiator
        let mut accepted = session_b.accept_stream().await.unwrap();
        assert_eq!(accepted.capability_session_id, capability_session_id);
        assert_eq!(accepted.payload_type_url, files::OFFER_TYPE_URL);
        let body = accepted.stream.recv.read_to_end(1024).await.unwrap();
        assert_eq!(body, b"in-band-file-bytes");
        accepted.stream.send.write_all(b"ack-ok").await.unwrap();
        accepted.stream.send.finish().unwrap();

        session_b
    });

    // Initiator dials Responder with Responder's pinned fingerprint
    let session_a = ep_a.connect(addr_b, "anchor.local", fp_b).await.unwrap();
    assert_eq!(session_a.peer_certificate_fingerprint(), Some(fp_b));
    assert_eq!(session_a.peer().node_id, [0xBB; NODE_ID_BYTES]);

    // Initiator opens files capability (odd ID = 1)
    let (req_a, cap_a) = session_a
        .request_capability_open("io.anchor.node", files::CAPABILITY_NAME, files::CAPABILITY_MAJOR)
        .await
        .unwrap();
    assert_eq!(cap_a % 2, 1);

    let SessionEvent::CapabilityOpened {
        response_to,
        capability_session_id,
    } = session_a.next_event().await.unwrap()
    else {
        panic!("expected CapabilityOpened");
    };
    assert_eq!(response_to, req_a);
    assert_eq!(capability_session_id, cap_a);

    // Approve Responder's clipboard capability open (even ID = 2)
    let SessionEvent::CapabilityOpenRequested {
        request_id,
        capability_session_id: cap_b,
        endpoint_id,
        capability_name,
        capability_major,
    } = session_a.next_event().await.unwrap()
    else {
        panic!("expected CapabilityOpenRequested from responder");
    };
    assert_eq!(cap_b % 2, 0);
    session_a
        .accept_capability_open(
            request_id,
            cap_b,
            &endpoint_id,
            &capability_name,
            capability_major,
        )
        .await
        .unwrap();

    // Receive clipboard record from Responder
    let SessionEvent::CapabilityRecord {
        capability_session_id: rec_cap,
        type_url,
        payload,
    } = session_a.next_event().await.unwrap()
    else {
        panic!("expected CapabilityRecord");
    };
    assert_eq!(rec_cap, cap_b);
    assert_eq!(type_url, clipboard::PUBLISH_TYPE_URL);
    let published = clipboard::decode_publish(&payload).unwrap();
    assert_eq!(published.revision, 1);

    // Open an in-band StreamHeader data stream (0 extra RTT) and exchange bytes
    let mut stream = session_a
        .open_stream(cap_a, files::OFFER_TYPE_URL)
        .await
        .unwrap();
    stream.send.write_all(b"in-band-file-bytes").await.unwrap();
    stream.send.finish().unwrap();
    let reply = stream.recv.read_to_end(1024).await.unwrap();
    assert_eq!(reply, b"ack-ok");

    let session_b = accept_task.await.unwrap();
    session_a.close(v2::ErrorCode::ConnectionClosing).await;
    session_b.close(v2::ErrorCode::ConnectionClosing).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_certificate_pin_is_rejected_at_tls_handshake() {
    let (ep_a, _fp_a, _addr_a) = make_endpoint("Laptop A", 0xAA, v2::DeviceKind::Desktop);
    let (ep_b, _fp_b, addr_b) = make_endpoint("Phone B", 0xBB, v2::DeviceKind::Phone);

    let accept_task = tokio::spawn(async move {
        if let Some(incoming) = ep_b.accept().await {
            let _ = incoming.accept().await;
        }
    });

    let wrong_pin = [0x99; SHA256_BYTES];
    let result = ep_a.connect(addr_b, "anchor.local", wrong_pin).await;
    assert!(result.is_err(), "mismatched cert pin must fail handshake");
    accept_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairing_session_completes_approval_without_device_id() {
    let (ep_a, fp_a, _addr_a) = make_endpoint("Laptop A", 0xAA, v2::DeviceKind::Desktop);
    let (ep_b, fp_b, addr_b) = make_endpoint("Phone B", 0xBB, v2::DeviceKind::Phone);
    let transcript_hash = [0x42; SHA256_BYTES];

    let accept_task = tokio::spawn(async move {
        let incoming = ep_b.accept().await.unwrap();
        let AcceptedSession::Pairing(pairing_b) = incoming.accept().await.unwrap() else {
            panic!("expected pairing session");
        };
        assert_eq!(pairing_b.peer_certificate_fingerprint(), Some(fp_a));
        let hello = pairing_b.received_hello().unwrap();
        assert_eq!(hello.node_id, [0xAA; NODE_ID_BYTES]);
        assert_eq!(hello.transcript_hash, transcript_hash);
        pairing_b.approve(transcript_hash, vec![]).await.unwrap();
        pairing_b
    });

    let pairing_a = ep_a
        .connect_pairing(addr_b, "anchor.local", Some(fp_b))
        .await
        .unwrap();
    pairing_a
        .send_hello(&pairing::Hello {
            node_id: [0xAA; NODE_ID_BYTES],
            display_name: "Laptop A".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            transcript_hash,
            invitation_id: vec![1; 16],
        })
        .await
        .unwrap();

    let outcome = pairing_a.wait_outcome().await.unwrap();
    assert_eq!(
        outcome,
        PairingOutcome::Approved {
            transcript_hash,
            approver_certificate_der: vec![],
        }
    );

    let pairing_b = accept_task.await.unwrap();
    pairing_a.close();
    pairing_b.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn datagram_flow_and_unopened_stream_rejection() {
    let (ep_a, _fp_a, _addr_a) = make_endpoint("Laptop A", 0xAA, v2::DeviceKind::Desktop);
    let (ep_b, fp_b, addr_b) = make_endpoint("Phone B", 0xBB, v2::DeviceKind::Phone);

    let accept_task = tokio::spawn(async move {
        let incoming = ep_b.accept().await.unwrap();
        let AcceptedSession::Normal(session_b) = incoming.accept().await.unwrap() else {
            panic!("expected normal session");
        };

        let SessionEvent::CapabilityOpenRequested {
            request_id,
            capability_session_id,
            endpoint_id,
            capability_name,
            capability_major,
        } = session_b.next_event().await.unwrap()
        else {
            panic!("expected CapabilityOpenRequested");
        };
        session_b
            .accept_capability_open(
                request_id,
                capability_session_id,
                &endpoint_id,
                &capability_name,
                capability_major,
            )
            .await
            .unwrap();

        let SessionEvent::DatagramFlowOpenRequested {
            request_id,
            flow_id,
            ..
        } = session_b.next_event().await.unwrap()
        else {
            panic!("expected DatagramFlowOpenRequested");
        };
        session_b
            .accept_datagram_flow_open(request_id, flow_id)
            .await
            .unwrap();

        let dgram = session_b.recv_datagram().await.unwrap();
        assert_eq!(dgram, Bytes::from_static(b"ANFR-test-datagram"));
        session_b
    });

    let session_a = ep_a.connect(addr_b, "anchor.local", fp_b).await.unwrap();

    // Attempting to open a stream before opening the capability must fail locally.
    let err = session_a
        .open_stream(999, screen::FRAME_TYPE_URL)
        .await
        .err()
        .expect("unopened capability must be rejected");
    assert!(matches!(err, SessionError::CapabilityNotOpen(999)));

    // Open screen capability and datagram flow
    let (_req, cap_id) = session_a
        .request_capability_open(
            "io.anchor.node",
            screen::CAPABILITY_NAME,
            screen::CAPABILITY_MAJOR,
        )
        .await
        .unwrap();
    assert!(matches!(
        session_a.next_event().await.unwrap(),
        SessionEvent::CapabilityOpened { .. }
    ));

    let (_flow_req, _flow_id) = session_a
        .request_datagram_flow_open(cap_id, screen::FRAME_TYPE_URL)
        .await
        .unwrap();
    assert!(matches!(
        session_a.next_event().await.unwrap(),
        SessionEvent::DatagramFlowOpened { .. }
    ));

    session_a
        .send_datagram(Bytes::from_static(b"ANFR-test-datagram"))
        .unwrap();

    let session_b = accept_task.await.unwrap();
    session_a.close(v2::ErrorCode::ConnectionClosing).await;
    session_b.close(v2::ErrorCode::ConnectionClosing).await;
}
