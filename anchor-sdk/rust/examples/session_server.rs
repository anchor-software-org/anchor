//! Rust v2 Session peer used for local Rust <-> Kotlin interop testing.

use std::fs;

use anchor_sdk::{
    AcceptedSession, AnchorEndpoint, EndpointConfig, EndpointIdentity, SessionEvent,
    SessionIdentity, clipboard, screen, v2,
};
use tokio::time::{Duration, sleep};

#[tokio::main]
async fn main() {
    let root = std::env::var("ANCHOR_TEST_CERT_DIR")
        .unwrap_or_else(|_| "../kotlin/src/androidTest/assets/mtls".into());
    let bind_addr =
        std::env::var("ANCHOR_TEST_BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:4452".into());

    let cert_pem = fs::read_to_string(format!("{root}/server-cert.pem")).unwrap();
    let key_pem = fs::read_to_string(format!("{root}/server-key.pem")).unwrap();

    let endpoint = AnchorEndpoint::bind(EndpointConfig {
        bind_address: bind_addr.parse().unwrap(),
        identity: EndpointIdentity::from_pem(cert_pem, key_pem),
        session_identity: SessionIdentity {
            node_id: [3; 32],
            display_name: "Rust v2 session fixture".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            endpoints: vec![v2::EndpointAdvertisement {
                endpoint_id: clipboard::ENDPOINT_ID.into(),
                capabilities: vec![clipboard::advertisement(), screen::advertisement()],
            }],
        },
    })
    .unwrap();

    println!("READY {}", endpoint.local_addr().unwrap().port());
    let incoming = endpoint.accept().await.unwrap();
    let AcceptedSession::Normal(session) = incoming.accept().await.unwrap() else {
        panic!("expected normal session");
    };
    println!("SESSION_READY {}", session.peer().display_name);

    let stream_session = session.clone();
    let stream_task = tokio::spawn(async move {
        if let Ok(mut accepted) = stream_session.accept_stream().await {
            let data = accepted.stream.recv.read_to_end(1024 * 1024).await.unwrap();
            println!("STREAM {}", String::from_utf8_lossy(&data));
            accepted
                .stream
                .send
                .write_all(b"rust-v2-stream-response")
                .await
                .unwrap();
            accepted.stream.send.finish().unwrap();
            sleep(Duration::from_millis(100)).await;
        }
    });

    while let Ok(event) = session.next_event().await {
        match event {
            SessionEvent::CapabilityOpenRequested {
                request_id,
                capability_session_id,
                endpoint_id,
                capability_name,
                capability_major,
            } => {
                session.ping(42).await.unwrap();
                session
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
            SessionEvent::CapabilityRecord {
                capability_session_id,
                type_url,
                payload,
            } => {
                if type_url == clipboard::PUBLISH_TYPE_URL {
                    let publish = clipboard::decode_publish(&payload).unwrap();
                    println!("RECORD ClipboardPublish revision={}", publish.revision);
                    session
                        .send_record(
                            capability_session_id,
                            clipboard::CLEAR_TYPE_URL,
                            clipboard::encode_clear([3; 32], publish.revision + 1),
                        )
                        .await
                        .unwrap();
                } else {
                    println!("RECORD {}", String::from_utf8_lossy(&payload));
                }
            }
            SessionEvent::DatagramFlowOpenRequested {
                request_id,
                flow_id,
                ..
            } => {
                session
                    .accept_datagram_flow_open(request_id, flow_id)
                    .await
                    .unwrap();
                let payload = session.recv_datagram().await.unwrap();
                println!("DATAGRAM {}", String::from_utf8_lossy(&payload));
            }
            SessionEvent::SessionClosed { .. } => break,
            _ => {}
        }
    }
    let _ = stream_task.await;
}
