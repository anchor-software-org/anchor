use std::time::Duration;

use anchor_core::{
    AnchorCore, CoreConfig, EnvironmentCapabilities, OperationState, VirtualOutputBackend,
};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, LinkPreference, NODE_ID_BYTES,
    PeerConnectionState, PeerEndpoint, PeerEvent, PeerId, PeersHandle, SHA256_BYTES, SessionEvent,
    SessionIdentity, TrustedPeer, sms, v2,
};
use prost::Message as _;
use rcgen::generate_simple_self_signed;

struct TestDesktop {
    id: PeerId,
    fp: [u8; SHA256_BYTES],
    name: String,
    core: AnchorCore,
    _dir: tempfile::TempDir,
}

impl TestDesktop {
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
                        capabilities: vec![sms::advertisement()],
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

struct MockPhone {
    id: PeerId,
    fp: [u8; SHA256_BYTES],
    name: String,
    peers: PeersHandle,
}

impl MockPhone {
    fn start(byte: u8, name: &str, advertise_sms: bool) -> Self {
        let cert = generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
        let identity =
            EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
        let fp = identity.certificate_fingerprint().unwrap();
        let endpoints = if advertise_sms {
            vec![v2::EndpointAdvertisement {
                endpoint_id: "io.anchor.phone".into(),
                capabilities: vec![sms::advertisement()],
            }]
        } else {
            vec![]
        };
        let peers = PeersHandle::start(EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity,
            session_identity: SessionIdentity {
                node_id: [byte; NODE_ID_BYTES],
                display_name: name.into(),
                device_kind: v2::DeviceKind::Phone as i32,
                endpoints,
            },
        })
        .unwrap();
        Self {
            id: PeerId([byte; NODE_ID_BYTES]),
            fp,
            name: name.into(),
            peers,
        }
    }
}

async fn pair_and_connect(desktop: &TestDesktop, phone: &MockPhone) {
    desktop
        .core
        .peers
        .add_trusted_peer(TrustedPeer {
            id: phone.id,
            display_name: phone.name.clone(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: phone.fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    desktop
        .core
        .peers
        .record_address(
            phone.id,
            PeerEndpoint::Udp(phone.peers.local_addr()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();

    phone
        .peers
        .add_trusted_peer(TrustedPeer {
            id: desktop.id,
            display_name: desktop.name.clone(),
            device_kind: v2::DeviceKind::Desktop as i32,
            certificate_fingerprint: desktop.fp,
            server_name: "anchor.local".into(),
        })
        .await
        .unwrap();
    phone
        .peers
        .record_address(
            desktop.id,
            PeerEndpoint::Udp(desktop.core.peers.local_addr()),
            LinkKind::LanWifi,
        )
        .await
        .unwrap();

    desktop.core.peers.connect(phone.id).await.unwrap();
    let mut rx = phone.peers.watch();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if rx.borrow().iter().any(|p| {
                p.id == desktop.id && matches!(p.connection, PeerConnectionState::Connected { .. })
            }) {
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("phone should see desktop connected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sms_conversation_list_snapshot_and_send_round_trip_over_quic() {
    let desktop = TestDesktop::start(0xB0, "Desktop");
    let phone = MockPhone::start(0xB1, "Phone", true);
    pair_and_connect(&desktop, &phone).await;

    // Spawn mock Android SMS provider on `phone`.
    let phone_peers = phone.peers.clone();
    let desktop_id = desktop.id;
    let provider_task = tokio::spawn(async move {
        let mut events = phone_peers.subscribe();
        while let Ok(ev) = events.recv().await {
            let PeerEvent::SessionEvent {
                peer,
                generation,
                event,
            } = ev
            else {
                continue;
            };
            if peer != desktop_id {
                continue;
            }
            match event {
                SessionEvent::CapabilityOpenRequested {
                    request_id,
                    capability_session_id,
                    endpoint_id,
                    capability_name,
                    capability_major,
                } if capability_name == sms::CAPABILITY_NAME
                    && capability_major == sms::CAPABILITY_MAJOR =>
                {
                    if let Ok(Some((cur_gen, session))) =
                        phone_peers.session_for(peer, LinkPreference::Fastest).await
                        && cur_gen == generation
                    {
                        let _ = session
                            .accept_capability_open(
                                request_id,
                                capability_session_id,
                                &endpoint_id,
                                &capability_name,
                                capability_major,
                            )
                            .await;
                    }
                }
                SessionEvent::CapabilityRecord {
                    capability_session_id,
                    type_url,
                    ..
                } if type_url == sms::CONVERSATION_LIST_REQUEST_TYPE_URL => {
                    if let Ok(Some((cur_gen, session))) =
                        phone_peers.session_for(peer, LinkPreference::Fastest).await
                        && cur_gen == generation
                    {
                        let list = sms::ConversationList {
                            latest_messages: vec![
                                sms::ConversationMessage {
                                    message_id: 101,
                                    conversation_id: 7,
                                    event: 0,
                                    body: "See you at noon!".into(),
                                    addresses: vec![v2::capabilities::sms::SmsAddress {
                                        address: "+15550101".into(),
                                        display_name: "Alice".into(),
                                        avatar_jpeg: vec![0xFF, 0xD8, 0xFF, 0xD9],
                                    }],
                                    timestamp_unix_ms: 1_700_000_200_000,
                                    message_type: 1,
                                    read: false,
                                    subscription_id: 1,
                                    attachments: vec![],
                                },
                                sms::ConversationMessage {
                                    message_id: 202,
                                    conversation_id: 8,
                                    event: 0,
                                    body: "Package delivered".into(),
                                    addresses: vec![v2::capabilities::sms::SmsAddress {
                                        address: "+15550102".into(),
                                        display_name: "Bob".into(),
                                        avatar_jpeg: vec![],
                                    }],
                                    timestamp_unix_ms: 1_700_000_100_000,
                                    message_type: 1,
                                    read: true,
                                    subscription_id: 1,
                                    attachments: vec![],
                                },
                            ],
                        };
                        let _ = session
                            .send_record(
                                capability_session_id,
                                sms::CONVERSATION_LIST_TYPE_URL,
                                list.encode_to_vec(),
                            )
                            .await;
                    }
                }
                SessionEvent::CapabilityRecord {
                    capability_session_id,
                    type_url,
                    payload,
                } if type_url == sms::CONVERSATION_REQUEST_TYPE_URL => {
                    let req = sms::ConversationRequest::decode(payload.as_slice()).unwrap();
                    if let Ok(Some((cur_gen, session))) =
                        phone_peers.session_for(peer, LinkPreference::Fastest).await
                        && cur_gen == generation
                    {
                        let snap = if req.before_timestamp_unix_ms <= 0 {
                            sms::ConversationSnapshot {
                                conversation_id: req.conversation_id,
                                has_more_before: true,
                                messages: vec![
                                    sms::ConversationMessage {
                                        message_id: 100,
                                        conversation_id: req.conversation_id,
                                        event: 0,
                                        body: "Are we still on?".into(),
                                        addresses: vec![v2::capabilities::sms::SmsAddress {
                                            address: "+15550101".into(),
                                            display_name: "Alice".into(),
                                            avatar_jpeg: vec![],
                                        }],
                                        timestamp_unix_ms: 1_700_000_150_000,
                                        message_type: 2, // SENT (outgoing)
                                        read: true,
                                        subscription_id: 1,
                                        attachments: vec![],
                                    },
                                    sms::ConversationMessage {
                                        message_id: 101,
                                        conversation_id: req.conversation_id,
                                        event: 0,
                                        body: "See you at noon!".into(),
                                        addresses: vec![v2::capabilities::sms::SmsAddress {
                                            address: "+15550101".into(),
                                            display_name: "Alice".into(),
                                            avatar_jpeg: vec![],
                                        }],
                                        timestamp_unix_ms: 1_700_000_200_000,
                                        message_type: 1, // INBOX (incoming)
                                        read: false,
                                        subscription_id: 1,
                                        attachments: vec![v2::capabilities::sms::SmsAttachment {
                                            part_id: 55,
                                            mime_type: "image/jpeg".into(),
                                            thumbnail_jpeg: vec![0xFF, 0xD8, 0xFF, 0xD9],
                                            transfer_id: "tx-55".into(),
                                        }],
                                    },
                                ],
                            }
                        } else {
                            sms::ConversationSnapshot {
                                conversation_id: req.conversation_id,
                                has_more_before: false,
                                messages: vec![sms::ConversationMessage {
                                    message_id: 99,
                                    conversation_id: req.conversation_id,
                                    event: 0,
                                    body: "Earlier message".into(),
                                    addresses: vec![v2::capabilities::sms::SmsAddress {
                                        address: "+15550101".into(),
                                        display_name: "Alice".into(),
                                        avatar_jpeg: vec![],
                                    }],
                                    timestamp_unix_ms: 1_700_000_100_000,
                                    message_type: 1,
                                    read: true,
                                    subscription_id: 1,
                                    attachments: vec![],
                                }],
                            }
                        };
                        let _ = session
                            .send_record(
                                capability_session_id,
                                sms::CONVERSATION_SNAPSHOT_TYPE_URL,
                                snap.encode_to_vec(),
                            )
                            .await;
                    }
                }
                SessionEvent::CapabilityRecord {
                    capability_session_id,
                    type_url,
                    payload,
                } if type_url == sms::SEND_TYPE_URL => {
                    let req = sms::decode_send(&payload).unwrap();
                    assert_eq!(req.address, "+15550101");
                    assert_eq!(req.body, "On my way!");
                    if let Ok(Some((cur_gen, session))) =
                        phone_peers.session_for(peer, LinkPreference::Fastest).await
                        && cur_gen == generation
                    {
                        let res = sms::SmsSendResult {
                            client_message_id: req.client_message_id,
                            accepted_by_platform: true,
                        };
                        let _ = session
                            .send_record(
                                capability_session_id,
                                sms::SEND_RESULT_TYPE_URL,
                                res.encode_to_vec(),
                            )
                            .await;
                    }
                }
                _ => {}
            }
        }
    });

    // 1. Request conversations -> verify ConversationList populates SmsState.
    desktop.core.sms.request_conversations(phone.id).await;
    let mut rx = desktop.core.sms.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let s = rx.borrow().clone();
            if let Some(threads) = s.conversations.get(&phone.id)
                && threads.len() == 2
            {
                assert_eq!(threads[0].thread_id, 7);
                assert_eq!(threads[0].display_name, "Alice");
                assert_eq!(threads[0].address, "+15550101");
                assert!(threads[0].unread);
                assert_eq!(threads[0].avatar_jpeg, vec![0xFF, 0xD8, 0xFF, 0xD9]);
                assert_eq!(threads[1].thread_id, 8);
                assert!(!threads[1].unread);
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("desktop should receive ConversationList");

    // 2. Request messages for thread 7 -> verify ConversationSnapshot + pagination.
    desktop.core.sms.request_messages(phone.id, 7, 0, 25).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let s = rx.borrow().clone();
            if let Some(thread) = s.messages.get(&(phone.id, 7))
                && !thread.loading
                && thread.messages.len() == 2
            {
                assert!(thread.has_more_before);
                assert!(thread.messages[0].outgoing);
                assert_eq!(thread.messages[0].body, "Are we still on?");
                assert!(!thread.messages[1].outgoing);
                assert_eq!(thread.messages[1].body, "See you at noon!");
                assert_eq!(thread.messages[1].attachments.len(), 1);
                assert_eq!(thread.messages[1].attachments[0].part_id, 55);
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("desktop should receive initial ConversationSnapshot");

    // 3. Load earlier page (before oldest timestamp) -> merges & updates has_more_before.
    desktop
        .core
        .sms
        .request_messages(phone.id, 7, 1_700_000_150_000, 25)
        .await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let s = rx.borrow().clone();
            if let Some(thread) = s.messages.get(&(phone.id, 7))
                && !thread.loading
                && thread.messages.len() == 3
            {
                assert!(!thread.has_more_before);
                assert_eq!(thread.messages[0].message_id, 99);
                assert_eq!(thread.messages[0].body, "Earlier message");
                assert_eq!(thread.messages[1].message_id, 100);
                assert_eq!(thread.messages[2].message_id, 101);
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("desktop should merge earlier ConversationSnapshot");

    // 4. Send SMS with real phone address -> verify SmsSendResult marks op Completed.
    let op_id = desktop
        .core
        .sms
        .send_to_address(phone.id, 7, "+15550101", "On my way!")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let s = rx.borrow().clone();
            if let Some(op) = s.pending.iter().find(|p| p.id == op_id)
                && op.state == OperationState::Completed
            {
                assert_eq!(op.address, "+15550101");
                assert_eq!(op.thread_id, 7);
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("SmsSend should complete upon SmsSendResult");

    provider_task.abort();
    desktop.core.shutdown().await;
    phone.peers.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inbound_sms_capability_open_reuses_session_and_auto_requests_conversations() {
    let desktop = TestDesktop::start(0xC0, "Desktop");
    // Android-style peer: does NOT advertise endpoints, opens org.anchor.sms@1 inbound on desktop.
    let phone = MockPhone::start(0xC1, "AndroidPhone", false);
    pair_and_connect(&desktop, &phone).await;

    let phone_peers = phone.peers.clone();
    let desktop_id = desktop.id;
    let mut events = phone_peers.subscribe();

    // Phone opens org.anchor.sms@1 inbound on Desktop.
    let (_, session) = phone_peers
        .session_for(desktop_id, LinkPreference::Fastest)
        .await
        .unwrap()
        .unwrap();
    let (_req_id, cid) = session
        .request_capability_open("io.anchor.desktop", sms::CAPABILITY_NAME, sms::CAPABILITY_MAJOR)
        .await
        .unwrap();

    // Desktop should accept and auto-send ConversationListRequest on the SAME capability_session_id.
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Ok(ev) = events.recv().await {
            if let PeerEvent::SessionEvent {
                peer,
                event:
                    SessionEvent::CapabilityRecord {
                        capability_session_id,
                        type_url,
                        ..
                    },
                ..
            } = ev
                && peer == desktop_id
                && type_url == sms::CONVERSATION_LIST_REQUEST_TYPE_URL
            {
                assert_eq!(
                    capability_session_id, cid,
                    "desktop must reuse the inbound capability session id"
                );
                let list = sms::ConversationList {
                    latest_messages: vec![sms::ConversationMessage {
                        message_id: 301,
                        conversation_id: 12,
                        event: 0,
                        body: "Auto-synced thread".into(),
                        addresses: vec![v2::capabilities::sms::SmsAddress {
                            address: "+15550199".into(),
                            display_name: "Charlie".into(),
                            avatar_jpeg: vec![],
                        }],
                        timestamp_unix_ms: 1_700_000_500_000,
                        message_type: 1,
                        read: false,
                        subscription_id: 1,
                        attachments: vec![],
                    }],
                };
                session
                    .send_record(cid, sms::CONVERSATION_LIST_TYPE_URL, list.encode_to_vec())
                    .await
                    .unwrap();
                return;
            }
        }
    })
    .await
    .expect("desktop should auto-request ConversationList on inbound sms open");

    let mut rx = desktop.core.sms.watch();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let s = rx.borrow().clone();
            if let Some(threads) = s.conversations.get(&phone.id)
                && threads.iter().any(|t| t.thread_id == 12 && t.display_name == "Charlie")
            {
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("desktop should populate conversations from auto-sync");

    desktop.core.shutdown().await;
    phone.peers.shutdown().await;
}
