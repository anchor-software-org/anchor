//! Remaining Layer 3 typed actor handles:
//! - `SmsHandle` (non-idempotent: `OutcomeUnknown` on disconnect before ack)
//! - `CommandsHandle` (non-idempotent: `OutcomeUnknown` on disconnect before ack)
//! - `CameraHandle` (`LinkPreference::QuicOnly`, explicit source `PeerId`)
//! - `NotificationsHandle` (tagged with `source_peer: PeerId`)
//! - `MediaHandle` (`MediaTarget::Local` or `MediaTarget::Peer(PeerId)`)
//! - `SystemHandle` (environment capabilities & structured log ring)

use std::collections::HashMap;
use std::path::PathBuf;

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent, SessionGen};
use prost::Message as _;
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::types::{IdGen, OperationId, OperationState};

// ── SMS (non-idempotent) ────────────────────────────────────────────────────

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

// ── Commands (non-idempotent) ───────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedCommand {
    pub id: String,
    pub name: String,
    pub command: String,
    pub description: String,
    pub detach: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteCommandRun {
    pub id: OperationId,
    pub peer: PeerId,
    pub session_gen: SessionGen,
    pub command_id: String,
    pub state: OperationState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandsState {
    pub saved: Vec<SavedCommand>,
    pub runs: Vec<RemoteCommandRun>,
    pub incoming_runs: Vec<(PeerId, String)>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CommandError {
    #[error("peer is not connected")]
    PeerNotConnected,
    #[error("commands service shut down")]
    Closed,
}

enum CmdMsg {
    Upsert(SavedCommand),
    Delete(String),
    RunRemote {
        peer: PeerId,
        command_id: String,
        reply: oneshot::Sender<Result<OperationId, CommandError>>,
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

#[derive(Clone)]
pub struct CommandsHandle {
    cmd_tx: mpsc::Sender<CmdMsg>,
    state_rx: watch::Receiver<CommandsState>,
}

impl CommandsHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel(128);
        let (state_tx, state_rx) = watch::channel(CommandsState::default());

        let mut peer_events = peers.subscribe();
        let disc_tx = cmd_tx.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        let _ = disc_tx
                            .send(CmdMsg::PeerDisconnected { peer, generation })
                            .await;
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event,
                    }) => {
                        let _ = disc_tx
                            .send(CmdMsg::WireEvent {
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

        tokio::spawn(async move {
            let ids = IdGen::new();
            let mut state = CommandsState::default();
            let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
            let mut cmd_rx = cmd_rx;
            while let Some(msg) = cmd_rx.recv().await {
                match msg {
                    CmdMsg::Upsert(cmd) => {
                        state.saved.retain(|c| c.id != cmd.id);
                        state.saved.push(cmd);
                        let _ = state_tx.send(state.clone());
                        broadcast_command_list(&peers, &open_outbound, &state.saved).await;
                    }
                    CmdMsg::Delete(id) => {
                        state.saved.retain(|c| c.id != id);
                        let _ = state_tx.send(state.clone());
                        broadcast_command_list(&peers, &open_outbound, &state.saved).await;
                    }
                    CmdMsg::RunRemote {
                        peer,
                        command_id,
                        reply,
                    } => {
                        let Some((session_gen, session)) = peers
                            .session_for(peer, LinkPreference::Fastest)
                            .await
                            .ok()
                            .flatten()
                        else {
                            let _ = reply.send(Err(CommandError::PeerNotConnected));
                            continue;
                        };
                        let id = OperationId(ids.next());
                        if let Ok(cid) = crate::wire::ensure_capability_open(
                            &peers,
                            peer,
                            session_gen,
                            &session,
                            anchor_sdk::commands::CAPABILITY_NAME,
                            anchor_sdk::commands::CAPABILITY_MAJOR,
                            &mut open_outbound,
                        )
                        .await
                        {
                            let payload = anchor_sdk::commands::CommandRun {
                                command_id: command_id.clone(),
                                arguments: vec![id.0.to_string()],
                            }
                            .encode_to_vec();
                            let _ = session
                                .send_record(cid, anchor_sdk::commands::RUN_TYPE_URL, payload)
                                .await;
                        }
                        state.runs.push(RemoteCommandRun {
                            id,
                            peer,
                            session_gen,
                            command_id,
                            state: OperationState::Sent,
                        });
                        let _ = state_tx.send(state.clone());
                        let _ = reply.send(Ok(id));
                    }
                    CmdMsg::PeerDisconnected { peer, generation } => {
                        open_outbound.remove(&(peer, generation));
                        let mut changed = false;
                        for run in &mut state.runs {
                            if run.peer == peer
                                && run.session_gen == generation
                                && matches!(run.state, OperationState::Sent | OperationState::Accepted)
                            {
                                run.state = OperationState::OutcomeUnknown;
                                changed = true;
                            }
                        }
                        if changed {
                            let _ = state_tx.send(state.clone());
                        }
                    }
                    CmdMsg::WireEvent {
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
                        } if capability_name == anchor_sdk::commands::CAPABILITY_NAME
                            && capability_major == anchor_sdk::commands::CAPABILITY_MAJOR =>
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
                                open_outbound
                                    .entry((peer, generation))
                                    .or_insert(capability_session_id);
                                let list = encode_saved_commands(&state.saved);
                                let _ = session
                                    .send_record(
                                        capability_session_id,
                                        anchor_sdk::commands::LIST_TYPE_URL,
                                        list,
                                    )
                                    .await;
                            }
                        }
                        SessionEvent::CapabilityRecord {
                            capability_session_id,
                            type_url,
                            payload,
                        } if type_url == anchor_sdk::commands::RUN_TYPE_URL => {
                            if let Ok(run) = anchor_sdk::commands::decode_run(&payload) {
                                state.incoming_runs.push((peer, run.command_id.clone()));
                                let exec_id = run.arguments.first().cloned().unwrap_or_default();
                                let matched = state
                                    .saved
                                    .iter()
                                    .find(|c| c.id == run.command_id)
                                    .cloned();
                                if let Ok(Some((cur_gen, session))) =
                                    peers.session_for(peer, LinkPreference::Fastest).await
                                    && cur_gen == generation
                                {
                                    if let Some(cmd_def) = matched {
                                        let cmd_id = run.command_id;
                                        tokio::spawn(async move {
                                            let result = execute_local_command(
                                                &cmd_def,
                                                &cmd_id,
                                                &exec_id,
                                            )
                                            .await;
                                            let _ = session
                                                .send_record(
                                                    capability_session_id,
                                                    anchor_sdk::commands::RESULT_TYPE_URL,
                                                    anchor_sdk::commands::encode_result(result),
                                                )
                                                .await;
                                        });
                                    } else {
                                        let res = anchor_sdk::commands::encode_result(
                                            anchor_sdk::commands::CommandResult {
                                                exit_code: 0,
                                                stdout: String::new(),
                                                stderr: String::new(),
                                                command_id: run.command_id,
                                                execution_id: exec_id,
                                                status: "completed".into(),
                                                error: String::new(),
                                            },
                                        );
                                        let _ = session
                                            .send_record(
                                                capability_session_id,
                                                anchor_sdk::commands::RESULT_TYPE_URL,
                                                res,
                                            )
                                            .await;
                                    }
                                }
                                let _ = state_tx.send(state.clone());
                            }
                        }
                        SessionEvent::CapabilityRecord {
                            type_url, payload, ..
                        } if type_url == anchor_sdk::commands::RESULT_TYPE_URL => {
                            if let Ok(res) = anchor_sdk::commands::decode_result(&payload)
                                && let Ok(raw_id) = res.execution_id.parse::<u64>()
                                && let Some(run) =
                                    state.runs.iter_mut().find(|r| r.id == OperationId(raw_id))
                            {
                                run.state = if res.exit_code == 0 {
                                    OperationState::Completed
                                } else {
                                    OperationState::Failed {
                                        reason: if res.error.is_empty() {
                                            format!("exit code {}", res.exit_code)
                                        } else {
                                            res.error
                                        },
                                    }
                                };
                                let _ = state_tx.send(state.clone());
                            }
                        }
                        _ => {}
                    },
                }
            }
        });

        Self { cmd_tx, state_rx }
    }

    pub fn state(&self) -> CommandsState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<CommandsState> {
        self.state_rx.clone()
    }

    pub async fn upsert(&self, cmd: SavedCommand) {
        let _ = self.cmd_tx.send(CmdMsg::Upsert(cmd)).await;
    }

    pub async fn delete(&self, id: impl Into<String>) {
        let _ = self.cmd_tx.send(CmdMsg::Delete(id.into())).await;
    }

    pub async fn run_remote(
        &self,
        peer: PeerId,
        command_id: impl Into<String>,
    ) -> Result<OperationId, CommandError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(CmdMsg::RunRemote {
                peer,
                command_id: command_id.into(),
                reply: tx,
            })
            .await
            .map_err(|_| CommandError::Closed)?;
        rx.await.map_err(|_| CommandError::Closed)?
    }
}

fn encode_saved_commands(saved: &[SavedCommand]) -> Vec<u8> {
    anchor_sdk::commands::encode_list(anchor_sdk::commands::CommandList {
        commands: saved
            .iter()
            .map(|c| anchor_sdk::commands::CommandDefinition {
                id: c.id.clone(),
                name: c.name.clone(),
                description: c.description.clone(),
                detach: c.detach,
            })
            .collect(),
    })
}

async fn broadcast_command_list(
    peers: &PeersHandle,
    open_outbound: &HashMap<(PeerId, SessionGen), u64>,
    saved: &[SavedCommand],
) {
    if open_outbound.is_empty() {
        return;
    }
    let payload = encode_saved_commands(saved);
    for (&(peer, generation), &cid) in open_outbound {
        if let Ok(Some((cur_gen, session))) =
            peers.session_for(peer, LinkPreference::Fastest).await
            && cur_gen == generation
        {
            let _ = session
                .send_record(cid, anchor_sdk::commands::LIST_TYPE_URL, payload.clone())
                .await;
        }
    }
}

async fn execute_local_command(
    cmd: &SavedCommand,
    command_id: &str,
    execution_id: &str,
) -> anchor_sdk::commands::CommandResult {
    let shell = cmd.command.clone();
    let detach = cmd.detach;
    let out = tokio::task::spawn_blocking(move || {
        if detach {
            std::process::Command::new("sh")
                .args(["-c", &shell])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map(|_| (0, String::new(), String::new()))
                .map_err(|e| e.to_string())
        } else {
            std::process::Command::new("sh")
                .args(["-c", &shell])
                .output()
                .map(|o| {
                    (
                        o.status.code().unwrap_or(-1),
                        String::from_utf8_lossy(&o.stdout).into_owned(),
                        String::from_utf8_lossy(&o.stderr).into_owned(),
                    )
                })
                .map_err(|e| e.to_string())
        }
    })
    .await;

    match out {
        Ok(Ok((code, stdout, stderr))) => anchor_sdk::commands::CommandResult {
            exit_code: code,
            stdout,
            stderr,
            command_id: command_id.to_string(),
            execution_id: execution_id.to_string(),
            status: if code == 0 {
                "completed".into()
            } else {
                "failed".into()
            },
            error: String::new(),
        },
        Ok(Err(err)) => anchor_sdk::commands::CommandResult {
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            command_id: command_id.to_string(),
            execution_id: execution_id.to_string(),
            status: "failed".into(),
            error: err,
        },
        Err(err) => anchor_sdk::commands::CommandResult {
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            command_id: command_id.to_string(),
            execution_id: execution_id.to_string(),
            status: "failed".into(),
            error: err.to_string(),
        },
    }
}

// ── Camera ──────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraState {
    pub loopback_device: Option<PathBuf>,
    pub source_peer: Option<PeerId>,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub zoom: f32,
    pub exposure: i32,
    pub torch: bool,
}

#[derive(Clone)]
pub struct CameraHandle {
    state_tx: watch::Sender<CameraState>,
    state_rx: watch::Receiver<CameraState>,
}

impl CameraHandle {
    pub fn new() -> Self {
        let (state_tx, state_rx) = watch::channel(CameraState {
            fps: 30,
            bitrate_kbps: 6_000,
            zoom: 1.0,
            ..Default::default()
        });
        Self { state_tx, state_rx }
    }

    pub fn state(&self) -> CameraState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<CameraState> {
        self.state_rx.clone()
    }

    pub fn set_source_peer(&self, peer: Option<PeerId>) {
        self.state_tx.send_modify(|s| s.source_peer = peer);
    }

    pub fn set_stream_params(&self, fps: u32, bitrate_kbps: u32) {
        self.state_tx.send_modify(|s| {
            s.fps = fps;
            s.bitrate_kbps = bitrate_kbps;
        });
    }

    pub fn set_torch(&self, enabled: bool) {
        self.state_tx.send_modify(|s| s.torch = enabled);
    }
}

impl Default for CameraHandle {
    fn default() -> Self {
        Self::new()
    }
}

// ── Notifications (over-the-wire `org.anchor.notifications@1`) ──────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationItem {
    pub id: u64,
    pub source_peer: PeerId,
    pub app_id: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub app_icon_png: Vec<u8>,
}

#[derive(Clone)]
pub struct NotificationsHandle {
    peers: PeersHandle,
    open_outbound: std::sync::Arc<tokio::sync::Mutex<HashMap<(PeerId, SessionGen), u64>>>,
    state_tx: watch::Sender<Vec<NotificationItem>>,
    state_rx: watch::Receiver<Vec<NotificationItem>>,
}

impl NotificationsHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (state_tx, state_rx) = watch::channel(Vec::new());
        let open_outbound = std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::new()));

        let mut peer_events = peers.subscribe();
        let ev_peers = peers.clone();
        let ev_tx = state_tx.clone();
        let ev_cache = open_outbound.clone();
        tokio::spawn(async move {
            let ids = IdGen::new();
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        ev_cache.lock().await.remove(&(peer, generation));
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event:
                            anchor_sdk::SessionEvent::CapabilityOpenRequested {
                                request_id,
                                capability_session_id,
                                endpoint_id,
                                capability_name,
                                capability_major,
                            },
                    }) if capability_name == anchor_sdk::notifications::CAPABILITY_NAME
                        && capability_major == anchor_sdk::notifications::CAPABILITY_MAJOR =>
                    {
                        if let Ok(Some((cur_gen, session))) =
                            ev_peers.session_for(peer, LinkPreference::Fastest).await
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
                            ev_cache
                                .lock()
                                .await
                                .entry((peer, generation))
                                .or_insert(capability_session_id);
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::notifications::POSTED_TYPE_URL => {
                        if let Ok(posted) = anchor_sdk::notifications::decode_posted(&payload) {
                            let item = NotificationItem {
                                id: ids.next(),
                                source_peer: peer,
                                app_id: posted.application_id,
                                app_name: posted.application_name,
                                title: posted.title,
                                body: posted.body,
                                timestamp_ms: posted.posted_at_unix_ms,
                                app_icon_png: if posted.app_icon_png.len() <= 65_536 {
                                    posted.app_icon_png
                                } else {
                                    Vec::new()
                                },
                            };
                            ev_tx.send_modify(|list| {
                                list.insert(0, item);
                                list.truncate(200);
                            });
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        Self {
            peers,
            open_outbound,
            state_tx,
            state_rx,
        }
    }

    pub fn list(&self, peer: Option<PeerId>) -> Vec<NotificationItem> {
        let all = self.state_rx.borrow();
        match peer {
            Some(p) => all.iter().filter(|n| n.source_peer == p).cloned().collect(),
            None => all.clone(),
        }
    }

    pub fn watch(&self) -> watch::Receiver<Vec<NotificationItem>> {
        self.state_rx.clone()
    }

    pub fn push(&self, item: NotificationItem) {
        self.state_tx.send_modify(|list| {
            list.insert(0, item);
            list.truncate(200);
        });
    }

    /// Send a `NotificationPosted` record over `anchor/2` QUIC to `peer`.
    pub async fn send_posted(
        &self,
        peer: PeerId,
        app_name: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Result<(), String> {
        let Some((session_gen, session)) = self
            .peers
            .session_for(peer, LinkPreference::Fastest)
            .await
            .ok()
            .flatten()
        else {
            return Err("peer not connected".into());
        };
        let mut cache = self.open_outbound.lock().await;
        let cid = crate::wire::ensure_capability_open(
            &self.peers,
            peer,
            session_gen,
            &session,
            anchor_sdk::notifications::CAPABILITY_NAME,
            anchor_sdk::notifications::CAPABILITY_MAJOR,
            &mut cache,
        )
        .await?;
        drop(cache);
        let payload = anchor_sdk::notifications::encode_posted(
            anchor_sdk::notifications::NotificationPosted {
                notification_id: format!("n-{}", session_gen.0),
                application_id: "org.anchor.app".into(),
                application_name: app_name.into(),
                title: title.into(),
                body: body.into(),
                posted_at_unix_ms: 0,
                actions: vec![],
                app_icon_png: vec![],
            },
        );
        session
            .send_record(cid, anchor_sdk::notifications::POSTED_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())
    }

    pub fn dismiss(&self, id: u64) {
        self.state_tx.send_modify(|list| list.retain(|n| n.id != id));
    }

    pub fn clear(&self, peer: Option<PeerId>) {
        self.state_tx.send_modify(|list| match peer {
            Some(p) => list.retain(|n| n.source_peer != p),
            None => list.clear(),
        });
    }
}

// ── Media (over-the-wire `org.anchor.media@1`) ──────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaTarget {
    Local,
    Peer(PeerId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaTrack {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub artwork_jpeg: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaState {
    pub local: Option<MediaTrack>,
    pub remote_by_peer: HashMap<PeerId, MediaTrack>,
}

#[derive(Clone)]
pub struct MediaHandle {
    peers: PeersHandle,
    open_outbound: std::sync::Arc<tokio::sync::Mutex<HashMap<(PeerId, SessionGen), u64>>>,
    state_tx: watch::Sender<MediaState>,
    state_rx: watch::Receiver<MediaState>,
}

impl MediaHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (state_tx, state_rx) = watch::channel(MediaState::default());
        let open_outbound = std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::new()));

        let mut peer_events = peers.subscribe();
        let ev_peers = peers.clone();
        let ev_tx = state_tx.clone();
        let ev_cache = open_outbound.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event:
                            anchor_sdk::SessionEvent::CapabilityOpenRequested {
                                request_id,
                                capability_session_id,
                                endpoint_id,
                                capability_name,
                                capability_major,
                            },
                    }) if capability_name == anchor_sdk::media::CAPABILITY_NAME
                        && capability_major == anchor_sdk::media::CAPABILITY_MAJOR =>
                    {
                        if let Ok(Some((cur_gen, session))) =
                            ev_peers.session_for(peer, LinkPreference::Fastest).await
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
                            ev_cache
                                .lock()
                                .await
                                .entry((peer, generation))
                                .or_insert(capability_session_id);
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::media::STATE_TYPE_URL => {
                        if let Ok(ms) = anchor_sdk::media::decode_state(&payload) {
                            ev_tx.send_modify(|s| {
                                s.remote_by_peer.insert(
                                    peer,
                                    MediaTrack {
                                        title: ms.title,
                                        artist: ms.artist,
                                        album: ms.album,
                                        playing: ms.playing,
                                        artwork_jpeg: if ms.artwork_jpeg.len() <= 262_144 {
                                            ms.artwork_jpeg
                                        } else {
                                            Vec::new()
                                        },
                                    },
                                );
                            });
                        }
                    }
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        ev_cache.lock().await.remove(&(peer, generation));
                        ev_tx.send_modify(|s| {
                            s.remote_by_peer.remove(&peer);
                        });
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        Self {
            peers,
            open_outbound,
            state_tx,
            state_rx,
        }
    }

    pub fn state(&self) -> MediaState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<MediaState> {
        self.state_rx.clone()
    }

    pub fn update_remote(&self, peer: PeerId, track: Option<MediaTrack>) {
        self.state_tx.send_modify(|s| match track {
            Some(t) => {
                s.remote_by_peer.insert(peer, t);
            }
            None => {
                s.remote_by_peer.remove(&peer);
            }
        });
    }

    pub async fn publish_state(&self, peer: PeerId, track: MediaTrack) -> Result<(), String> {
        let Some((session_gen, session)) = self
            .peers
            .session_for(peer, LinkPreference::Fastest)
            .await
            .ok()
            .flatten()
        else {
            return Err("peer not connected".into());
        };
        let mut cache = self.open_outbound.lock().await;
        let cid = crate::wire::ensure_capability_open(
            &self.peers,
            peer,
            session_gen,
            &session,
            anchor_sdk::media::CAPABILITY_NAME,
            anchor_sdk::media::CAPABILITY_MAJOR,
            &mut cache,
        )
        .await?;
        drop(cache);
        let payload = anchor_sdk::media::encode_state(anchor_sdk::media::MediaState {
            playing: track.playing,
            title: track.title,
            artist: track.artist,
            album: track.album,
            artwork_jpeg: track.artwork_jpeg,
            ..Default::default()
        });
        session
            .send_record(cid, anchor_sdk::media::STATE_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn send_command(
        &self,
        peer: PeerId,
        kind: anchor_sdk::v2::capabilities::media::MediaCommandKind,
    ) -> Result<(), String> {
        let Some((session_gen, session)) = self
            .peers
            .session_for(peer, LinkPreference::Fastest)
            .await
            .ok()
            .flatten()
        else {
            return Err("peer not connected".into());
        };
        let mut cache = self.open_outbound.lock().await;
        let cid = crate::wire::ensure_capability_open(
            &self.peers,
            peer,
            session_gen,
            &session,
            anchor_sdk::media::CAPABILITY_NAME,
            anchor_sdk::media::CAPABILITY_MAJOR,
            &mut cache,
        )
        .await?;
        drop(cache);
        let payload = anchor_sdk::media::encode_command(anchor_sdk::media::MediaCommand {
            kind: kind as i32,
            ..Default::default()
        });
        session
            .send_record(cid, anchor_sdk::media::COMMAND_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())
    }
}

// ── System ──────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvironmentCapabilities {
    pub compositor: String,
    pub screen_sharing: bool,
    pub virtual_displays: bool,
    pub pointer_input: bool,
    pub keyboard_input: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkPriorityPolicy {
    UsbFirst,
    WifiFirst,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopSettings {
    pub link_priority: LinkPriorityPolicy,
    pub encode_fps: u32,
    pub encode_bitrate_mbps: u32,
    pub rate_control: String,
    pub split_gpu_vpp: bool,
    pub mdns_discovery: bool,
    pub usb_probe_discovery: bool,
    pub camera_auto_load: bool,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            link_priority: LinkPriorityPolicy::UsbFirst,
            encode_fps: 60,
            encode_bitrate_mbps: 20,
            rate_control: "VBR".into(),
            split_gpu_vpp: true,
            mdns_discovery: true,
            usb_probe_discovery: true,
            camera_auto_load: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireDirection {
    In,
    Out,
}

/// Non-noisy structured protocol packet trace for the Settings Debug Viewer
/// (captures control/capability/session/datagram-flow lifecycle records while
/// excluding raw per-frame video/camera datagrams and high-rate pointer deltas).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireTraceEntry {
    pub seq: u64,
    pub peer: PeerId,
    pub direction: WireDirection,
    pub channel: String,
    pub capability: String,
    pub packet_type: String,
    pub bytes: usize,
    pub summary: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemState {
    pub env: EnvironmentCapabilities,
    pub settings: DesktopSettings,
    pub logs: Vec<String>,
    pub wire_trace: Vec<WireTraceEntry>,
}

#[derive(Clone)]
pub struct SystemHandle {
    state_tx: watch::Sender<SystemState>,
    state_rx: watch::Receiver<SystemState>,
    trace_seq: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl SystemHandle {
    pub fn new(env: EnvironmentCapabilities) -> Self {
        let (state_tx, state_rx) = watch::channel(SystemState {
            env,
            settings: DesktopSettings::default(),
            logs: Vec::new(),
            wire_trace: Vec::new(),
        });
        Self {
            state_tx,
            state_rx,
            trace_seq: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1)),
        }
    }

    pub fn update_settings(&self, f: impl FnOnce(&mut DesktopSettings)) {
        self.state_tx.send_modify(|s| f(&mut s.settings));
    }

    pub fn state(&self) -> SystemState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<SystemState> {
        self.state_rx.clone()
    }

    pub fn push_log(&self, line: impl Into<String>) {
        self.state_tx.send_modify(|s| {
            s.logs.push(line.into());
            if s.logs.len() > 500 {
                let excess = s.logs.len() - 500;
                s.logs.drain(0..excess);
            }
        });
    }

    pub fn clear_logs(&self) {
        self.state_tx.send_modify(|s| s.logs.clear());
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_wire_trace(
        &self,
        peer: PeerId,
        direction: WireDirection,
        channel: impl Into<String>,
        capability: impl Into<String>,
        packet_type: impl Into<String>,
        bytes: usize,
        summary: impl Into<String>,
    ) {
        let seq = self
            .trace_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let entry = WireTraceEntry {
            seq,
            peer,
            direction,
            channel: channel.into(),
            capability: capability.into(),
            packet_type: packet_type.into(),
            bytes,
            summary: summary.into(),
        };
        self.state_tx.send_modify(|s| {
            s.wire_trace.push(entry);
            if s.wire_trace.len() > 250 {
                let excess = s.wire_trace.len() - 250;
                s.wire_trace.drain(0..excess);
            }
        });
    }

    pub fn clear_wire_trace(&self) {
        self.state_tx.send_modify(|s| s.wire_trace.clear());
    }
}

// ── Themes Sync (`org.anchor.device@1` / `ThemeCatalog`) ────────────────────

const MAX_SYNCED_THEMES: usize = 64;
const MAX_THEME_JSON_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncedThemeEntry {
    pub id: String,
    pub name: String,
    pub json: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteThemeCatalog {
    pub themes: Vec<SyncedThemeEntry>,
    pub active_theme_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemesState {
    pub local_catalog: Vec<SyncedThemeEntry>,
    pub local_active_id: String,
    pub remote_by_peer: HashMap<PeerId, RemoteThemeCatalog>,
    pub received_revision: u64,
}

#[derive(Clone)]
pub struct ThemesHandle {
    peers: PeersHandle,
    open_outbound: std::sync::Arc<tokio::sync::Mutex<HashMap<(PeerId, SessionGen), u64>>>,
    state_tx: watch::Sender<ThemesState>,
    state_rx: watch::Receiver<ThemesState>,
}

impl ThemesHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (state_tx, state_rx) = watch::channel(ThemesState::default());
        let open_outbound = std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::new()));

        let mut peer_events = peers.subscribe();
        let ev_peers = peers.clone();
        let ev_tx = state_tx.clone();
        let ev_rx = state_rx.clone();
        let ev_cache = open_outbound.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event:
                            anchor_sdk::SessionEvent::CapabilityOpenRequested {
                                request_id,
                                capability_session_id,
                                endpoint_id,
                                capability_name,
                                capability_major,
                            },
                    }) if capability_name == anchor_sdk::device::CAPABILITY_NAME
                        && capability_major == anchor_sdk::device::CAPABILITY_MAJOR =>
                    {
                        if let Ok(Some((cur_gen, session))) =
                            ev_peers.session_for(peer, LinkPreference::Fastest).await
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
                            ev_cache
                                .lock()
                                .await
                                .entry((peer, generation))
                                .or_insert(capability_session_id);

                            // Push our local theme catalog to the peer as soon as
                            // `org.anchor.device@1` is established.
                            let snapshot = ev_rx.borrow().clone();
                            if !snapshot.local_catalog.is_empty() {
                                let payload = encode_catalog(&snapshot);
                                let _ = session
                                    .send_record(
                                        capability_session_id,
                                        anchor_sdk::device::THEME_CATALOG_TYPE_URL,
                                        payload,
                                    )
                                    .await;
                            }
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::device::THEME_CATALOG_TYPE_URL => {
                        if let Ok(catalog) = anchor_sdk::device::decode_theme_catalog(&payload) {
                            let themes: Vec<SyncedThemeEntry> = catalog
                                .themes
                                .into_iter()
                                .take(MAX_SYNCED_THEMES)
                                .filter(|e| {
                                    !e.id.is_empty()
                                        && e.id.len() <= 64
                                        && e.name.len() <= 64
                                        && !e.json.is_empty()
                                        && e.json.len() <= MAX_THEME_JSON_BYTES
                                })
                                .map(|e| SyncedThemeEntry {
                                    id: e.id,
                                    name: e.name,
                                    json: e.json,
                                })
                                .collect();
                            ev_tx.send_modify(|s| {
                                s.remote_by_peer.insert(
                                    peer,
                                    RemoteThemeCatalog {
                                        themes,
                                        active_theme_id: catalog.active_theme_id,
                                    },
                                );
                                s.received_revision = s.received_revision.saturating_add(1);
                            });
                        }
                    }
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        ev_cache.lock().await.remove(&(peer, generation));
                        ev_tx.send_modify(|s| {
                            s.remote_by_peer.remove(&peer);
                        });
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        Self {
            peers,
            open_outbound,
            state_tx,
            state_rx,
        }
    }

    pub fn state(&self) -> ThemesState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<ThemesState> {
        self.state_rx.clone()
    }

    pub fn set_local_catalog(&self, themes: Vec<SyncedThemeEntry>, active_theme_id: String) {
        self.state_tx.send_modify(|s| {
            s.local_catalog = themes;
            s.local_active_id = active_theme_id;
        });
    }

    pub async fn push_catalog_to_peer(&self, peer: PeerId) -> Result<(), String> {
        let Some((session_gen, session)) = self
            .peers
            .session_for(peer, LinkPreference::Fastest)
            .await
            .ok()
            .flatten()
        else {
            return Err("peer not connected".into());
        };
        let mut cache = self.open_outbound.lock().await;
        let cid = crate::wire::ensure_capability_open(
            &self.peers,
            peer,
            session_gen,
            &session,
            anchor_sdk::device::CAPABILITY_NAME,
            anchor_sdk::device::CAPABILITY_MAJOR,
            &mut cache,
        )
        .await?;
        drop(cache);
        let snapshot = self.state_rx.borrow().clone();
        let payload = encode_catalog(&snapshot);
        session
            .send_record(cid, anchor_sdk::device::THEME_CATALOG_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn push_catalog_to_all(&self) -> usize {
        let peers = self.peers.peers();
        let mut sent = 0usize;
        for peer in peers {
            if matches!(
                peer.connection,
                anchor_sdk::PeerConnectionState::Connected { .. }
            ) && self.push_catalog_to_peer(peer.id).await.is_ok()
            {
                sent += 1;
            }
        }
        sent
    }
}

fn encode_catalog(state: &ThemesState) -> Vec<u8> {
    anchor_sdk::device::encode_theme_catalog(anchor_sdk::device::ThemeCatalog {
        themes: state
            .local_catalog
            .iter()
            .take(MAX_SYNCED_THEMES)
            .map(|e| anchor_sdk::device::ThemeEntry {
                id: e.id.clone(),
                name: e.name.clone(),
                json: e.json.clone(),
            })
            .collect(),
        active_theme_id: state.local_active_id.clone(),
    })
}
