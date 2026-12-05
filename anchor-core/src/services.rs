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
    pub body: String,
    pub state: OperationState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmsState {
    pub pending: Vec<PendingSms>,
    pub incoming_sends: Vec<(PeerId, String, String)>,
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
        body: String,
        reply: oneshot::Sender<Result<OperationId, SmsError>>,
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

        tokio::spawn(async move {
            let ids = IdGen::new();
            let mut ops: HashMap<OperationId, PendingSms> = HashMap::new();
            let mut incoming_sends: Vec<(PeerId, String, String)> = Vec::new();
            let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
            let mut cmd_rx = cmd_rx;
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    SmsCmd::Send {
                        peer,
                        thread_id,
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
                                address: thread_id.to_string(),
                                body: body.clone(),
                            });
                            let _ = session
                                .send_record(cid, anchor_sdk::sms::SEND_TYPE_URL, payload)
                                .await;
                        }
                        ops.insert(
                            id,
                            PendingSms {
                                id,
                                peer,
                                session_gen,
                                thread_id,
                                body,
                                state: OperationState::Sent,
                            },
                        );
                        let _ = state_tx.send(SmsState {
                            pending: ops.values().cloned().collect(),
                            incoming_sends: incoming_sends.clone(),
                        });
                        let _ = reply.send(Ok(id));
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
                            let _ = state_tx.send(SmsState {
                                pending: ops.values().cloned().collect(),
                                incoming_sends: incoming_sends.clone(),
                            });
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
                        if changed {
                            let _ = state_tx.send(SmsState {
                                pending: ops.values().cloned().collect(),
                                incoming_sends: incoming_sends.clone(),
                            });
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
                                let _ = state_tx.send(SmsState {
                                    pending: ops.values().cloned().collect(),
                                    incoming_sends: incoming_sends.clone(),
                                });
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
                                let _ = state_tx.send(SmsState {
                                    pending: ops.values().cloned().collect(),
                                    incoming_sends: incoming_sends.clone(),
                                });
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

    pub async fn send(
        &self,
        peer: PeerId,
        thread_id: i64,
        body: impl Into<String>,
    ) -> Result<OperationId, SmsError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SmsCmd::Send {
                peer,
                thread_id,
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
                    }
                    CmdMsg::Delete(id) => {
                        state.saved.retain(|c| c.id != id);
                        let _ = state_tx.send(state.clone());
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
                            payload,
                        } if type_url == anchor_sdk::commands::RUN_TYPE_URL => {
                            if let Ok(run) = anchor_sdk::commands::decode_run(&payload) {
                                state.incoming_runs.push((peer, run.command_id.clone()));
                                let exec_id = run.arguments.first().cloned().unwrap_or_default();
                                if let Ok(Some((cur_gen, session))) =
                                    peers.session_for(peer, LinkPreference::Fastest).await
                                    && cur_gen == generation
                                {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaTrack {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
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
            ..Default::default()
        });
        session
            .send_record(cid, anchor_sdk::media::STATE_TYPE_URL, payload)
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemState {
    pub env: EnvironmentCapabilities,
    pub settings: DesktopSettings,
    pub logs: Vec<String>,
}

#[derive(Clone)]
pub struct SystemHandle {
    state_tx: watch::Sender<SystemState>,
    state_rx: watch::Receiver<SystemState>,
}

impl SystemHandle {
    pub fn new(env: EnvironmentCapabilities) -> Self {
        let (state_tx, state_rx) = watch::channel(SystemState {
            env,
            settings: DesktopSettings::default(),
            logs: Vec::new(),
        });
        Self { state_tx, state_rx }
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
}
