use std::net::SocketAddr;

use anchor_sdk::{
    AcceptedSession, AnchorEndpoint, EndpointConfig, EndpointIdentity, NODE_ID_BYTES,
    PairingOutcome, SHA256_BYTES, SessionError, SessionEvent, SessionIdentity, audio, camera,
    clipboard, files, pairing, screen, v2, video_frame,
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
                camera::advertisement(),
                audio::advertisement(),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_camera_and_bidirectional_audio_flows_demux_cleanly() {
    let (ep_a, _fp_a, _addr_a) = make_endpoint("Desktop A", 0xAA, v2::DeviceKind::Desktop);
    let (ep_b, fp_b, addr_b) = make_endpoint("Phone B", 0xBB, v2::DeviceKind::Phone);

    let accept_task = tokio::spawn(async move {
        let incoming = ep_b.accept().await.expect("incoming connection");
        let AcceptedSession::Normal(session_b) = incoming.accept().await.unwrap() else {
            panic!("expected normal session");
        };

        let mut cam_cap_id = 0u64;
        let mut audio_cap_id = 0u64;
        for _ in 0..2 {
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
            if capability_name == camera::CAPABILITY_NAME {
                cam_cap_id = capability_session_id;
            } else if capability_name == audio::CAPABILITY_NAME {
                audio_cap_id = capability_session_id;
            }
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
        }

        let mut d2p_flow_id = 0u64;
        let mut cam_flow_id = 0u64;
        let mut p2d_flow_id = 0u64;
        for _ in 0..3 {
            let SessionEvent::DatagramFlowOpenRequested {
                request_id,
                capability_session_id,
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
            if capability_session_id == cam_cap_id {
                cam_flow_id = flow_id;
            } else if p2d_flow_id == 0 {
                p2d_flow_id = flow_id;
            } else {
                d2p_flow_id = flow_id;
            }
        }

        let recv_session = session_b.clone();
        let recv_d2p = tokio::spawn(async move {
            let mut got = Vec::new();
            for _ in 0..5 {
                let dgram = recv_session
                    .recv_datagram_for_flow(d2p_flow_id)
                    .await
                    .unwrap();
                let (hdr, payload) = video_frame::FrameHeader::decode(&dgram).unwrap();
                assert_eq!(hdr.kind, video_frame::FRAME_KIND_AUDIO);
                assert_eq!(hdr.flow_id, d2p_flow_id);
                assert_eq!(hdr.flags, video_frame::FLAG_AUDIO_OPUS);
                got.push(payload.to_vec());
            }
            got
        });

        for seq in 0..5u64 {
            let cam_pkt = video_frame::fragment_frame_with_flags(
                video_frame::FRAME_KIND_CAMERA,
                video_frame::FLAG_KEYFRAME,
                cam_cap_id,
                cam_flow_id,
                seq,
                seq * 33_000,
                1,
                &[0xCA, seq as u8],
            )
            .unwrap();
            session_b.send_datagrams(&cam_pkt).unwrap();

            let mic_pkt = video_frame::fragment_frame_with_flags(
                video_frame::FRAME_KIND_AUDIO,
                video_frame::FLAG_AUDIO_PCM_S16LE,
                audio_cap_id,
                p2d_flow_id,
                seq,
                seq * 20_000,
                1,
                &[0xA1, seq as u8],
            )
            .unwrap();
            session_b.send_datagrams(&mic_pkt).unwrap();
        }

        let d2p_received = recv_d2p.await.unwrap();
        assert_eq!(d2p_received.len(), 5);
        session_b
    });

    let session_a = ep_a.connect(addr_b, "anchor.local", fp_b).await.unwrap();

    let (_req, cam_cap_id) = session_a
        .request_capability_open(
            "io.anchor.node",
            camera::CAPABILITY_NAME,
            camera::CAPABILITY_MAJOR,
        )
        .await
        .unwrap();
    assert!(matches!(
        session_a.next_event().await.unwrap(),
        SessionEvent::CapabilityOpened { .. }
    ));

    let (_req, audio_cap_id) = session_a
        .request_capability_open(
            "io.anchor.node",
            audio::CAPABILITY_NAME,
            audio::CAPABILITY_MAJOR,
        )
        .await
        .unwrap();
    assert!(matches!(
        session_a.next_event().await.unwrap(),
        SessionEvent::CapabilityOpened { .. }
    ));

    let (_r1, cam_flow_id) = session_a
        .request_datagram_flow_open(cam_cap_id, camera::FRAME_TYPE_URL)
        .await
        .unwrap();
    assert!(matches!(
        session_a.next_event().await.unwrap(),
        SessionEvent::DatagramFlowOpened { .. }
    ));

    let (_r2, p2d_flow_id) = session_a
        .request_datagram_flow_open(audio_cap_id, audio::FRAME_TYPE_URL)
        .await
        .unwrap();
    assert!(matches!(
        session_a.next_event().await.unwrap(),
        SessionEvent::DatagramFlowOpened { .. }
    ));

    let (_r3, d2p_flow_id) = session_a
        .request_datagram_flow_open(audio_cap_id, audio::FRAME_TYPE_URL)
        .await
        .unwrap();
    assert!(matches!(
        session_a.next_event().await.unwrap(),
        SessionEvent::DatagramFlowOpened { .. }
    ));

    let s_cam = session_a.clone();
    let cam_task = tokio::spawn(async move {
        let mut count = 0usize;
        for _ in 0..5 {
            let dgram = s_cam.recv_datagram_for_flow(cam_flow_id).await.unwrap();
            let (hdr, payload) = video_frame::FrameHeader::decode(&dgram).unwrap();
            assert_eq!(hdr.kind, video_frame::FRAME_KIND_CAMERA);
            assert_eq!(hdr.flow_id, cam_flow_id);
            assert_eq!(payload[0], 0xCA);
            count += 1;
        }
        count
    });

    let s_mic = session_a.clone();
    let mic_task = tokio::spawn(async move {
        let mut count = 0usize;
        for _ in 0..5 {
            let dgram = s_mic.recv_datagram_for_flow(p2d_flow_id).await.unwrap();
            let (hdr, payload) = video_frame::FrameHeader::decode(&dgram).unwrap();
            assert_eq!(hdr.kind, video_frame::FRAME_KIND_AUDIO);
            assert_eq!(hdr.flow_id, p2d_flow_id);
            assert_eq!(payload[0], 0xA1);
            count += 1;
        }
        count
    });

    for seq in 0..5u64 {
        let pkt = video_frame::fragment_frame_with_flags(
            video_frame::FRAME_KIND_AUDIO,
            video_frame::FLAG_AUDIO_OPUS,
            audio_cap_id,
            d2p_flow_id,
            seq,
            seq * 20_000,
            1,
            &[0xD2, seq as u8],
        )
        .unwrap();
        session_a.send_datagrams(&pkt).unwrap();
    }

    assert_eq!(cam_task.await.unwrap(), 5);
    assert_eq!(mic_task.await.unwrap(), 5);

    let session_b = accept_task.await.unwrap();
    session_a.close(v2::ErrorCode::ConnectionClosing).await;
    session_b.close(v2::ErrorCode::ConnectionClosing).await;
}

#[test]
fn a_restarted_peer_says_it_lost_the_connection() {
    let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
    let identity = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fingerprint = identity.certificate_fingerprint().unwrap();
    let start = |port: u16| {
        AnchorEndpoint::bind(EndpointConfig {
            bind_address: SocketAddr::from(([127, 0, 0, 1], port)),
            identity: identity.clone(),
            session_identity: SessionIdentity {
                node_id: [0xAA; NODE_ID_BYTES],
                display_name: "Desktop".into(),
                device_kind: v2::DeviceKind::Desktop as i32,
                endpoints: vec![],
            },
        })
    };

    // Dropping its runtime stops it without a goodbye, like a crash.
    let first_run = tokio::runtime::Runtime::new().unwrap();
    let phone_run = tokio::runtime::Runtime::new().unwrap();
    let (phone, _, _) = phone_run.block_on(async { make_endpoint("Phone", 0xBB, v2::DeviceKind::Phone) });
    let desktop = first_run.block_on(async { start(0).unwrap() });
    let addr = desktop.local_addr().unwrap();
    first_run.spawn(async move {
        let accepted = desktop.accept().await.unwrap().accept().await;
        std::future::pending::<()>().await;
        drop(accepted);
    });
    let session = phone_run
        .block_on(phone.connect(addr, "anchor.local", fingerprint))
        .unwrap();
    first_run.shutdown_background();

    phone_run.block_on(async {
        let restarted = loop {
            match start(addr.port()) {
                Ok(endpoint) => break endpoint,
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
            }
        };
        let lost = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while session.ping(1).await.is_ok() && session.next_event().await.is_ok() {}
        });
        lost.await.expect("the phone should learn that its connection is gone");
        drop(restarted);
    });
}
