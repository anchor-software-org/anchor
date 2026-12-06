use std::collections::HashMap;

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent, SessionGen};
use prost::Message as _;
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::types::{IdGen, OperationId, OperationState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingSms {
    pub id: OperationId,
    pub peer: PeerId,
    pub session_gen: SessionGen,
    pub thread_id: i64,
    pub address: String,
    pub body: String,
    pub state: OperationState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmsThreadSummary {
    pub thread_id: i64,
    pub display_name: String,
    pub address: String,
    pub avatar_jpeg: Vec<u8>,
    pub last_body: String,
    pub last_timestamp_ms: u64,
    pub unread: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmsAttachmentPreview {
    pub part_id: i64,
    pub mime_type: String,
    pub thumbnail_jpeg: Vec<u8>,
    pub transfer_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmsChatMessage {
    pub message_id: i64,
    pub thread_id: i64,
    pub address: String,
    pub display_name: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub outgoing: bool,
    pub read: bool,
    pub attachments: Vec<SmsAttachmentPreview>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmsThreadMessages {
    pub messages: Vec<SmsChatMessage>,
    pub has_more_before: bool,
    pub loading: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmsState {
    pub pending: Vec<PendingSms>,
    pub incoming_sends: Vec<(PeerId, String, String)>,
    pub conversations: HashMap<PeerId, Vec<SmsThreadSummary>>,
    pub messages: HashMap<(PeerId, i64), SmsThreadMessages>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SmsError {
    #[error("peer is not connected")]
    PeerNotConnected,
    #[error("SMS service shut down")]
    Closed,
}

enum SmsCmd {
    Send {
        peer: PeerId,
        thread_id: i64,
        address: String,
        body: String,
        reply: oneshot::Sender<Result<OperationId, SmsError>>,
    },
    RequestConversations {
        peer: PeerId,
    },
    RequestMessages {
        peer: PeerId,
        conversation_id: i64,
        before_timestamp_unix_ms: i64,
        limit: u32,
    },
    RequestAttachment {
        peer: PeerId,
        part_id: i64,
        transfer_id: String,
    },
    Ack {
        id: OperationId,
        succeeded: bool,
        reason: Option<String>,
    },
    PeerDisconnected {
        peer: PeerId,
        generation: SessionGen,
    },
    WireEvent {
        peer: PeerId,
        generation: SessionGen,
        event: SessionEvent,
    },
}

fn summarize_addresses(
    addresses: &[anchor_sdk::v2::capabilities::sms::SmsAddress],
    fallback_thread_id: i64,
) -> (String, String, Vec<u8>) {
    let first_addr = addresses
        .first()
        .map(|a| a.address.clone())
        .unwrap_or_default();
    let avatar = addresses
        .iter()
        .find(|a| !a.avatar_jpeg.is_empty())
        .map(|a| a.avatar_jpeg.clone())
        .unwrap_or_default();
    let display = if addresses.is_empty() {
        format!("Thread {fallback_thread_id}")
    } else {
        let names: Vec<String> = addresses
            .iter()
            .map(|a| {
                if !a.display_name.trim().is_empty() {
                    a.display_name.trim().to_string()
                } else {
                    a.address.clone()
                }
            })
            .filter(|s| !s.is_empty())
            .collect();
        if names.is_empty() {
            format!("Thread {fallback_thread_id}")
        } else {
            names.join(", ")
        }
    };
    (display, first_addr, avatar)
}

fn convert_conversation_message(
    msg: anchor_sdk::sms::ConversationMessage,
) -> SmsChatMessage {
    let (display_name, address, _) = summarize_addresses(&msg.addresses, msg.conversation_id);
    // Android Telephony.TextBasedSmsColumns: 1 = INBOX, 2 = SENT, 4 = OUTBOX, 5 = FAILED, 6 = QUEUED.
    let outgoing = matches!(msg.message_type, 2 | 4 | 5 | 6);
    let attachments = msg
        .attachments
        .into_iter()
        .map(|a| SmsAttachmentPreview {
            part_id: a.part_id,
            mime_type: a.mime_type,
            thumbnail_jpeg: a.thumbnail_jpeg,
            transfer_id: a.transfer_id,
        })
        .collect();
    SmsChatMessage {
        message_id: msg.message_id,
        thread_id: msg.conversation_id,
        address,
        display_name,
        body: msg.body,
        timestamp_ms: msg.timestamp_unix_ms,
        outgoing,
        read: msg.read,
        attachments,
    }
}

fn publish_sms_state(
    state_tx: &watch::Sender<SmsState>,
    ops: &HashMap<OperationId, PendingSms>,
    incoming_sends: &[(PeerId, String, String)],
    conversations: &HashMap<PeerId, Vec<SmsThreadSummary>>,
    messages: &HashMap<(PeerId, i64), SmsThreadMessages>,
) {
    let _ = state_tx.send(SmsState {
        pending: ops.values().cloned().collect(),
        incoming_sends: incoming_sends.to_vec(),
        conversations: conversations.clone(),
        messages: messages.clone(),
    });
}

#[derive(Clone)]
pub struct SmsHandle {
    cmd_tx: mpsc::Sender<SmsCmd>,
    state_rx: watch::Receiver<SmsState>,
}

impl SmsHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel(128);
        let (state_tx, state_rx) = watch::channel(SmsState::default());

        let mut peer_events = peers.subscribe();
        let disc_tx = cmd_tx.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        let _ = disc_tx
                            .send(SmsCmd::PeerDisconnected { peer, generation })
                            .await;
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event,
                    }) => {
                        let _ = disc_tx
                            .send(SmsCmd::WireEvent {
                                peer,
                                generation,
                                event,
                            })
                            .await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        let auto_req_tx = cmd_tx.clone();
        tokio::spawn(async move {
            let ids = IdGen::new();
            let mut ops: HashMap<OperationId, PendingSms> = HashMap::new();
            let mut incoming_sends: Vec<(PeerId, String, String)> = Vec::new();
            let mut conversations: HashMap<PeerId, Vec<SmsThreadSummary>> = HashMap::new();
            let mut messages: HashMap<(PeerId, i64), SmsThreadMessages> = HashMap::new();
            let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
            let mut cmd_rx = cmd_rx;
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    SmsCmd::Send {
                        peer,
                        thread_id,
                        address,
                        body,
                        reply,
                    } => {
                        let Some((session_gen, session)) = peers
                            .session_for(peer, LinkPreference::Fastest)
                            .await
                            .ok()
                            .flatten()
                        else {
                            let _ = reply.send(Err(SmsError::PeerNotConnected));
                            continue;
                        };
                        let id = OperationId(ids.next());
                        if let Ok(cid) = crate::wire::ensure_capability_open(
                            &peers,
                            peer,
                            session_gen,
                            &session,
                            anchor_sdk::sms::CAPABILITY_NAME,
                            anchor_sdk::sms::CAPABILITY_MAJOR,
                            &mut open_outbound,
                        )
                        .await
                        {
                            let payload = anchor_sdk::sms::encode_send(anchor_sdk::sms::SmsSend {
                                client_message_id: id.0.to_string(),
                                address: address.clone(),
                                body: body.clone(),
                            });
                            if session
                                .send_record(cid, anchor_sdk::sms::SEND_TYPE_URL, payload)
                                .await
                                .is_err()
                            {
                                open_outbound.remove(&(peer, session_gen));
                            }
                        }
                        ops.insert(
                            id,
                            PendingSms {
                                id,
                                peer,
                                session_gen,
                                thread_id,
                                address,
                                body,
                                state: OperationState::Sent,
                            },
                        );
                        publish_sms_state(
                            &state_tx,
                            &ops,
                            &incoming_sends,
                            &conversations,
                            &messages,
                        );
                        let _ = reply.send(Ok(id));
                    }
                    SmsCmd::RequestConversations { peer } => {
                        if let Ok(Some((session_gen, session))) =
                            peers.session_for(peer, LinkPreference::Fastest).await
                            && let Ok(cid) = crate::wire::ensure_capability_open(
                                &peers,
                                peer,
                                session_gen,
                                &session,
                                anchor_sdk::sms::CAPABILITY_NAME,
                                anchor_sdk::sms::CAPABILITY_MAJOR,
                                &mut open_outbound,
                            )
                            .await
                        {
                            let payload = anchor_sdk::sms::encode_conversation_list_request(
                                anchor_sdk::sms::ConversationListRequest {},
                            );
                            if session
                                .send_record(
                                    cid,
                                    anchor_sdk::sms::CONVERSATION_LIST_REQUEST_TYPE_URL,
                                    payload,
                                )
                                .await
                                .is_err()
                            {
                                open_outbound.remove(&(peer, session_gen));
                            }
                        }
                    }
                    SmsCmd::RequestMessages {
                        peer,
                        conversation_id,
                        before_timestamp_unix_ms,
                        limit,
                    } => {
                        messages.entry((peer, conversation_id)).or_default().loading = true;
                        publish_sms_state(
                            &state_tx,
                            &ops,
                            &incoming_sends,
                            &conversations,
                            &messages,
                        );
                        let mut sent = false;
                        if let Ok(Some((session_gen, session))) =
                            peers.session_for(peer, LinkPreference::Fastest).await
                            && let Ok(cid) = crate::wire::ensure_capability_open(
                                &peers,
                                peer,
                                session_gen,
                                &session,
                                anchor_sdk::sms::CAPABILITY_NAME,
                                anchor_sdk::sms::CAPABILITY_MAJOR,
                                &mut open_outbound,
                            )
                            .await
                        {
                            let payload = anchor_sdk::sms::encode_conversation_request(
                                anchor_sdk::sms::ConversationRequest {
                                    conversation_id,
                                    before_timestamp_unix_ms,
                                    limit,
                                },
                            );
                            match session
                                .send_record(
                                    cid,
                                    anchor_sdk::sms::CONVERSATION_REQUEST_TYPE_URL,
                                    payload,
                                )
                                .await
                            {
                                Ok(()) => sent = true,
                                Err(_) => {
                                    open_outbound.remove(&(peer, session_gen));
                                }
                            }
                        }
                        if !sent {
                            if let Some(entry) = messages.get_mut(&(peer, conversation_id)) {
                                entry.loading = false;
                            }
                            publish_sms_state(
                                &state_tx,
                                &ops,
                                &incoming_sends,
                                &conversations,
                                &messages,
                            );
                        }
                    }
                    SmsCmd::RequestAttachment {
                        peer,
                        part_id,
                        transfer_id,
                    } => {
                        if let Ok(Some((session_gen, session))) =
                            peers.session_for(peer, LinkPreference::Fastest).await
                            && let Ok(cid) = crate::wire::ensure_capability_open(
                                &peers,
                                peer,
                                session_gen,
                                &session,
                                anchor_sdk::sms::CAPABILITY_NAME,
                                anchor_sdk::sms::CAPABILITY_MAJOR,
                                &mut open_outbound,
                            )
                            .await
                        {
                            let payload = anchor_sdk::sms::encode_attachment_request(
                                anchor_sdk::sms::AttachmentRequest {
                                    part_id,
                                    transfer_id,
                                },
                            );
                            if session
                                .send_record(
                                    cid,
                                    anchor_sdk::sms::ATTACHMENT_REQUEST_TYPE_URL,
                                    payload,
                                )
                                .await
                                .is_err()
                            {
                                open_outbound.remove(&(peer, session_gen));
                            }
                        }
                    }
                    SmsCmd::Ack {
                        id,
                        succeeded,
                        reason,
                    } => {
                        if let Some(op) = ops.get_mut(&id) {
                            op.state = if succeeded {
                                OperationState::Completed
                            } else {
                                OperationState::Failed {
                                    reason: reason.unwrap_or_else(|| "send failed".into()),
                                }
                            };
                            publish_sms_state(
                                &state_tx,
                                &ops,
                                &incoming_sends,
                                &conversations,
                                &messages,
                            );
                        }
                    }
                    SmsCmd::PeerDisconnected { peer, generation } => {
                        open_outbound.remove(&(peer, generation));
                        let mut changed = false;
                        for op in ops.values_mut() {
                            if op.peer == peer
                                && op.session_gen == generation
                                && matches!(op.state, OperationState::Sent | OperationState::Accepted)
                            {
                                // Non-idempotent: NEVER auto-retry; report OutcomeUnknown.
                                op.state = OperationState::OutcomeUnknown;
                                changed = true;
                            }
                        }
                        for ((p, _), thread) in messages.iter_mut() {
                            if *p == peer && thread.loading {
                                thread.loading = false;
                                changed = true;
                            }
                        }
                        if changed {
                            publish_sms_state(
                                &state_tx,
                                &ops,
                                &incoming_sends,
                                &conversations,
                                &messages,
                            );
                        }
                    }
                    SmsCmd::WireEvent {
                        peer,
                        generation,
                        event,
                    } => match event {
                        SessionEvent::CapabilityOpenRequested {
                            request_id,
                            capability_session_id,
                            endpoint_id,
                            capability_name,
                            capability_major,
                        } if capability_name == anchor_sdk::sms::CAPABILITY_NAME
                            && capability_major == anchor_sdk::sms::CAPABILITY_MAJOR =>
                        {
                            if let Ok(Some((cur_gen, session))) =
                                peers.session_for(peer, LinkPreference::Fastest).await
                                && cur_gen == generation
                                && session
                                    .accept_capability_open(
                                        request_id,
                                        capability_session_id,
                                        &endpoint_id,
                                        &capability_name,
                                        capability_major,
                                    )
                                    .await
                                    .is_ok()
                            {
                                // Capability sessions are bidirectional: reuse this open
                                // session for Desktop -> Phone requests & sends as well.
                                open_outbound
                                    .entry((peer, generation))
                                    .or_insert(capability_session_id);
                                // Auto-request conversation list shortly after open so
                                // threads populate immediately when a phone connects.
                                let tx = auto_req_tx.clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                                    let _ = tx.send(SmsCmd::RequestConversations { peer }).await;
                                });
                            }
                        }
                        SessionEvent::CapabilityRecord {
                            capability_session_id,
                            type_url,
                            payload,
                        } if type_url == anchor_sdk::sms::SEND_TYPE_URL => {
                            if let Ok(req) = anchor_sdk::sms::decode_send(&payload) {
                                incoming_sends.push((peer, req.client_message_id.clone(), req.body));
                                if let Ok(Some((cur_gen, session))) =
                                    peers.session_for(peer, LinkPreference::Fastest).await
                                    && cur_gen == generation
                                {
                                    let res = anchor_sdk::sms::SmsSendResult {
                                        client_message_id: req.client_message_id,
                                        accepted_by_platform: true,
                                    }
                                    .encode_to_vec();
                                    let _ = session
                                        .send_record(
                                            capability_session_id,
                                            anchor_sdk::sms::SEND_RESULT_TYPE_URL,
                                            res,
                                        )
                                        .await;
                                }
                                publish_sms_state(
                                    &state_tx,
                                    &ops,
                                    &incoming_sends,
                                    &conversations,
                                    &messages,
                                );
                            }
                        }
                        SessionEvent::CapabilityRecord {
                            type_url, payload, ..
                        } if type_url == anchor_sdk::sms::SEND_RESULT_TYPE_URL => {
                            if let Ok(res) = anchor_sdk::sms::SmsSendResult::decode(payload.as_slice())
                                && let Ok(raw_id) = res.client_message_id.parse::<u64>()
                                && let Some(op) = ops.get_mut(&OperationId(raw_id))
                            {
                                op.state = if res.accepted_by_platform {
                                    OperationState::Completed
                                } else {
                                    OperationState::Failed {
                                        reason: "rejected by remote platform".into(),
                                    }
                                };
                                publish_sms_state(
                                    &state_tx,
                                    &ops,
                                    &incoming_sends,
                                    &conversations,
                                    &messages,
                                );
                            }
                        }
                        SessionEvent::CapabilityRecord {
                            type_url, payload, ..
                        } if type_url == anchor_sdk::sms::CONVERSATION_LIST_TYPE_URL => {
                            if let Ok(list) = anchor_sdk::sms::decode_conversation_list(&payload) {
                                let mut summaries: Vec<SmsThreadSummary> = list
                                    .latest_messages
                                    .into_iter()
                                    .map(|m| {
                                        let (display_name, address, avatar_jpeg) =
                                            summarize_addresses(&m.addresses, m.conversation_id);
                                        SmsThreadSummary {
                                            thread_id: m.conversation_id,
                                            display_name,
                                            address,
                                            avatar_jpeg,
                                            last_body: m.body,
                                            last_timestamp_ms: m.timestamp_unix_ms,
                                            unread: !m.read,
                                        }
                                    })
                                    .collect();
                                summaries
                                    .sort_by(|a, b| b.last_timestamp_ms.cmp(&a.last_timestamp_ms));
                                conversations.insert(peer, summaries);
                                publish_sms_state(
                                    &state_tx,
                                    &ops,
                                    &incoming_sends,
                                    &conversations,
                                    &messages,
                                );
                            }
                        }
                        SessionEvent::CapabilityRecord {
                            type_url, payload, ..
                        } if type_url == anchor_sdk::sms::CONVERSATION_SNAPSHOT_TYPE_URL => {
                            if let Ok(snap) =
                                anchor_sdk::sms::decode_conversation_snapshot(&payload)
                            {
                                let thread_id = snap.conversation_id;
                                let entry = messages.entry((peer, thread_id)).or_default();
                                for raw_msg in snap.messages {
                                    let converted = convert_conversation_message(raw_msg);
                                    if let Some(existing) = entry
                                        .messages
                                        .iter_mut()
                                        .find(|m| m.message_id == converted.message_id)
                                    {
                                        *existing = converted;
                                    } else {
                                        entry.messages.push(converted);
                                    }
                                }
                                entry.messages.sort_by(|a, b| {
                                    a.timestamp_ms
                                        .cmp(&b.timestamp_ms)
                                        .then_with(|| a.message_id.cmp(&b.message_id))
                                });
                                entry.has_more_before = snap.has_more_before;
                                entry.loading = false;

                                if let Some(latest) = entry.messages.last()
                                    && let Some(threads) = conversations.get_mut(&peer)
                                    && let Some(t) =
                                        threads.iter_mut().find(|t| t.thread_id == thread_id)
                                    && latest.timestamp_ms >= t.last_timestamp_ms
                                {
                                    t.last_body = latest.body.clone();
                                    t.last_timestamp_ms = latest.timestamp_ms;
                                    threads.sort_by(|a, b| {
                                        b.last_timestamp_ms.cmp(&a.last_timestamp_ms)
                                    });
                                }

                                publish_sms_state(
                                    &state_tx,
                                    &ops,
                                    &incoming_sends,
                                    &conversations,
                                    &messages,
                                );
                            }
                        }
                        SessionEvent::CapabilityRecord {
                            type_url, payload, ..
                        } if type_url == anchor_sdk::sms::MESSAGE_TYPE_URL => {
                            if let Ok(msg) = anchor_sdk::sms::decode_message(&payload) {
                                let thread_id = msg.conversation_id.parse::<i64>().unwrap_or(0);
                                let message_id = msg
                                    .message_id
                                    .parse::<i64>()
                                    .unwrap_or(msg.timestamp_unix_ms as i64);
                                let chat_msg = SmsChatMessage {
                                    message_id,
                                    thread_id,
                                    address: msg.address.clone(),
                                    display_name: msg.address.clone(),
                                    body: msg.body.clone(),
                                    timestamp_ms: msg.timestamp_unix_ms,
                                    outgoing: msg.outgoing,
                                    read: msg.outgoing,
                                    attachments: Vec::new(),
                                };
                                let entry = messages.entry((peer, thread_id)).or_default();
                                if let Some(existing) = entry
                                    .messages
                                    .iter_mut()
                                    .find(|m| m.message_id == chat_msg.message_id)
                                {
                                    *existing = chat_msg;
                                } else {
                                    entry.messages.push(chat_msg);
                                }
                                entry.messages.sort_by(|a, b| {
                                    a.timestamp_ms
                                        .cmp(&b.timestamp_ms)
                                        .then_with(|| a.message_id.cmp(&b.message_id))
                                });

                                let threads = conversations.entry(peer).or_default();
                                if let Some(t) =
                                    threads.iter_mut().find(|t| t.thread_id == thread_id)
                                {
                                    if msg.timestamp_unix_ms >= t.last_timestamp_ms {
                                        t.last_body = msg.body;
                                        t.last_timestamp_ms = msg.timestamp_unix_ms;
                                    }
                                    if !msg.outgoing {
                                        t.unread = true;
                                    }
                                } else {
                                    threads.push(SmsThreadSummary {
                                        thread_id,
                                        display_name: if msg.address.is_empty() {
                                            format!("Thread {thread_id}")
                                        } else {
                                            msg.address.clone()
                                        },
                                        address: msg.address,
                                        avatar_jpeg: Vec::new(),
                                        last_body: msg.body,
                                        last_timestamp_ms: msg.timestamp_unix_ms,
                                        unread: !msg.outgoing,
                                    });
                                }
                                threads.sort_by(|a, b| {
                                    b.last_timestamp_ms.cmp(&a.last_timestamp_ms)
                                });

                                publish_sms_state(
                                    &state_tx,
                                    &ops,
                                    &incoming_sends,
                                    &conversations,
                                    &messages,
                                );
                            }
                        }
                        _ => {}
                    },
                }
            }
        });

        Self { cmd_tx, state_rx }
    }

    pub fn state(&self) -> SmsState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<SmsState> {
        self.state_rx.clone()
    }

    pub async fn request_conversations(&self, peer: PeerId) {
        let _ = self
            .cmd_tx
            .send(SmsCmd::RequestConversations { peer })
            .await;
    }

    pub async fn request_messages(
        &self,
        peer: PeerId,
        conversation_id: i64,
        before_timestamp_unix_ms: i64,
        limit: u32,
    ) {
        let _ = self
            .cmd_tx
            .send(SmsCmd::RequestMessages {
                peer,
                conversation_id,
                before_timestamp_unix_ms,
                limit,
            })
            .await;
    }

    pub async fn request_attachment(
        &self,
        peer: PeerId,
        part_id: i64,
        transfer_id: impl Into<String>,
    ) {
        let _ = self
            .cmd_tx
            .send(SmsCmd::RequestAttachment {
                peer,
                part_id,
                transfer_id: transfer_id.into(),
            })
            .await;
    }

    pub async fn send(
        &self,
        peer: PeerId,
        thread_id: i64,
        body: impl Into<String>,
    ) -> Result<OperationId, SmsError> {
        self.send_to_address(peer, thread_id, thread_id.to_string(), body)
            .await
    }

    pub async fn send_to_address(
        &self,
        peer: PeerId,
        thread_id: i64,
        address: impl Into<String>,
        body: impl Into<String>,
    ) -> Result<OperationId, SmsError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SmsCmd::Send {
                peer,
                thread_id,
                address: address.into(),
                body: body.into(),
                reply: tx,
            })
            .await
            .map_err(|_| SmsError::Closed)?;
        rx.await.map_err(|_| SmsError::Closed)?
    }

    pub async fn mark_acknowledged(&self, id: OperationId, succeeded: bool, reason: Option<String>) {
        let _ = self
            .cmd_tx
            .send(SmsCmd::Ack {
                id,
                succeeded,
                reason,
            })
            .await;
    }
}
