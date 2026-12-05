//! `DisplayHandle`: independent per-peer display extension and mirroring
//! sessions (`OutputId -> PeerId`), replacing the legacy global streaming toggle.

use std::collections::HashMap;

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent, SessionGen, screen, v2};
use prost::Message as _;
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::types::{DisplaySessionId, IdGen, OutputId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub id: OutputId,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub is_virtual: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayMode {
    Mirror {
        output: OutputId,
    },
    Extend {
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplaySessionState {
    Starting,
    Live,
    Disconnected,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureMetrics {
    pub fps: u32,
    pub avg_frame_ms: u32,
    pub frame_size_bytes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplaySession {
    pub id: DisplaySessionId,
    pub peer: PeerId,
    pub session_gen: SessionGen,
    pub output: OutputId,
    pub mode: DisplayMode,
    pub state: DisplaySessionState,
    pub metrics: Option<CaptureMetrics>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayState {
    pub outputs: Vec<OutputInfo>,
    pub sessions: Vec<DisplaySession>,
    pub remote_screen_starts: HashMap<PeerId, String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DisplayError {
    #[error("peer is not connected on a QUIC link")]
    PeerNotConnected,
    #[error("peer does not advertise screen capability")]
    CapabilityUnavailable,
    #[error("output {0} does not exist")]
    UnknownOutput(String),
    #[error("display session {0:?} not found")]
    UnknownSession(DisplaySessionId),
    #[error("display service shut down")]
    Closed,
}

/// Platform hook for creating/removing virtual outputs (Sway today, mockable in tests).
pub trait OutputBackend: Send + Sync + 'static {
    fn list_outputs(&self) -> Vec<OutputInfo>;
    fn create_virtual_output(&self, width: u32, height: u32, refresh_mhz: Option<u32>) -> Result<OutputInfo, String>;
    fn remove_virtual_output(&self, id: &OutputId) -> Result<(), String>;
}

/// Default in-memory output backend for headless testing and non-Sway hosts.
#[derive(Default)]
pub struct VirtualOutputBackend {
    next_id: IdGen,
}

impl OutputBackend for VirtualOutputBackend {
    fn list_outputs(&self) -> Vec<OutputInfo> {
        Vec::new()
    }

    fn create_virtual_output(
        &self,
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
    ) -> Result<OutputInfo, String> {
        let idx = self.next_id.next();
        let name = format!("HEADLESS-{idx}");
        Ok(OutputInfo {
            id: OutputId(name.clone()),
            name,
            width,
            height,
            refresh_mhz: refresh_mhz.unwrap_or(60_000),
            is_virtual: true,
        })
    }

    fn remove_virtual_output(&self, _id: &OutputId) -> Result<(), String> {
        Ok(())
    }
}

enum Cmd {
    SetOutputs(Vec<OutputInfo>),
    Start {
        peer: PeerId,
        mode: DisplayMode,
        reply: oneshot::Sender<Result<DisplaySessionId, DisplayError>>,
    },
    Stop {
        id: DisplaySessionId,
        reply: oneshot::Sender<Result<(), DisplayError>>,
    },
    RemoveVirtualOutput {
        id: OutputId,
        reply: oneshot::Sender<Result<(), DisplayError>>,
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

/// Cheap-to-clone actor handle for display extension & mirroring (`LinkPreference::QuicOnly`).
#[derive(Clone)]
pub struct DisplayHandle {
    cmd_tx: mpsc::Sender<Cmd>,
    state_rx: watch::Receiver<DisplayState>,
}

impl DisplayHandle {
    pub fn spawn(peers: PeersHandle, backend: Box<dyn OutputBackend>) -> Self {
        let initial = DisplayState {
            outputs: backend.list_outputs(),
            sessions: Vec::new(),
            remote_screen_starts: HashMap::new(),
        };
        let (cmd_tx, cmd_rx) = mpsc::channel(128);
        let (state_tx, state_rx) = watch::channel(initial.clone());

        // Forward peer disconnect & wire events into the Display actor.
        let mut peer_events = peers.subscribe();
        let disc_tx = cmd_tx.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        let _ = disc_tx
                            .send(Cmd::PeerDisconnected { peer, generation })
                            .await;
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event,
                    }) => {
                        let _ = disc_tx
                            .send(Cmd::WireEvent {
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

        tokio::spawn(run_display_actor(peers, backend, initial, cmd_rx, state_tx));

        Self { cmd_tx, state_rx }
    }

    pub fn state(&self) -> DisplayState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<DisplayState> {
        self.state_rx.clone()
    }

    pub async fn set_outputs(&self, outputs: Vec<OutputInfo>) {
        let _ = self.cmd_tx.send(Cmd::SetOutputs(outputs)).await;
    }

    /// Bind an output (or newly created virtual display) exclusively to `peer`.
    /// Uses `LinkPreference::QuicOnly` and verifies the peer advertises `org.anchor.screen`.
    pub async fn start_session(
        &self,
        peer: PeerId,
        mode: DisplayMode,
    ) -> Result<DisplaySessionId, DisplayError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::Start {
                peer,
                mode,
                reply: tx,
            })
            .await
            .map_err(|_| DisplayError::Closed)?;
        rx.await.map_err(|_| DisplayError::Closed)?
    }

    pub async fn stop_session(&self, id: DisplaySessionId) -> Result<(), DisplayError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::Stop { id, reply: tx })
            .await
            .map_err(|_| DisplayError::Closed)?;
        rx.await.map_err(|_| DisplayError::Closed)?
    }

    pub async fn remove_virtual_output(&self, id: OutputId) -> Result<(), DisplayError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::RemoveVirtualOutput { id, reply: tx })
            .await
            .map_err(|_| DisplayError::Closed)?;
        rx.await.map_err(|_| DisplayError::Closed)?
    }
}

async fn run_display_actor(
    peers: PeersHandle,
    backend: Box<dyn OutputBackend>,
    mut state: DisplayState,
    mut cmd_rx: mpsc::Receiver<Cmd>,
    state_tx: watch::Sender<DisplayState>,
) {
    let ids = IdGen::new();
    let mut sessions: HashMap<DisplaySessionId, DisplaySession> = HashMap::new();
    let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();

    let publish = |state: &mut DisplayState,
                   sessions: &HashMap<DisplaySessionId, DisplaySession>,
                   tx: &watch::Sender<DisplayState>| {
        let mut list: Vec<_> = sessions.values().cloned().collect();
        list.sort_by_key(|s| s.id.0);
        state.sessions = list;
        let _ = tx.send(state.clone());
    };

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Cmd::SetOutputs(outputs) => {
                state.outputs = outputs;
                let _ = state_tx.send(state.clone());
            }
            Cmd::Start { peer, mode, reply } => {
                // Screen streaming strictly requires a QUIC link.
                let Some((session_gen, session)) = peers
                    .session_for(peer, LinkPreference::QuicOnly)
                    .await
                    .ok()
                    .flatten()
                else {
                    let _ = reply.send(Err(DisplayError::PeerNotConnected));
                    continue;
                };
                let peer_snap = peers.peer(peer);
                let has_inbound_screen = open_outbound.contains_key(&(peer, session_gen));
                let supports_screen = has_inbound_screen
                    || peer_snap.is_some_and(|p| {
                        p.has_capability(screen::CAPABILITY_NAME, screen::CAPABILITY_MAJOR)
                    });
                if !supports_screen {
                    let _ = reply.send(Err(DisplayError::CapabilityUnavailable));
                    continue;
                }

                let output_id = match &mode {
                    DisplayMode::Mirror { output } => {
                        if !state.outputs.iter().any(|o| &o.id == output) {
                            let _ = reply.send(Err(DisplayError::UnknownOutput(output.0.clone())));
                            continue;
                        }
                        output.clone()
                    }
                    DisplayMode::Extend {
                        width,
                        height,
                        refresh_mhz,
                    } => match backend.create_virtual_output(*width, *height, *refresh_mhz) {
                        Ok(info) => {
                            let id = info.id.clone();
                            state.outputs.push(info);
                            id
                        }
                        Err(err) => {
                            let _ = reply.send(Err(DisplayError::UnknownOutput(err)));
                            continue;
                        }
                    },
                };

                // Open org.anchor.screen@1 over QUIC and send ScreenStart.
                if let Ok(cid) = crate::wire::ensure_capability_open(
                    &peers,
                    peer,
                    session_gen,
                    &session,
                    screen::CAPABILITY_NAME,
                    screen::CAPABILITY_MAJOR,
                    &mut open_outbound,
                )
                .await
                {
                    let start_bytes = v2::capabilities::screen::ScreenStart {
                        max_fps: 60,
                        target_bitrate_kbps: 20_000,
                        output_id: output_id.0.clone(),
                    }
                    .encode_to_vec();
                    let _ = session
                        .send_record(cid, screen::START_TYPE_URL, start_bytes)
                        .await;
                }

                let id = DisplaySessionId(ids.next());
                sessions.insert(
                    id,
                    DisplaySession {
                        id,
                        peer,
                        session_gen,
                        output: output_id,
                        mode,
                        state: DisplaySessionState::Live,
                        metrics: None,
                    },
                );
                publish(&mut state, &sessions, &state_tx);
                let _ = reply.send(Ok(id));
            }
            Cmd::Stop { id, reply } => {
                if let Some(removed) = sessions.remove(&id) {
                    if let Some(&cid) = open_outbound.get(&(removed.peer, removed.session_gen))
                        && let Ok(Some((cur_gen, session))) =
                            peers.session_for(removed.peer, LinkPreference::QuicOnly).await
                        && cur_gen == removed.session_gen
                    {
                        let stop_bytes = v2::capabilities::screen::ScreenStop {}.encode_to_vec();
                        let _ = session
                            .send_record(cid, screen::STOP_TYPE_URL, stop_bytes)
                            .await;
                    }
                    if matches!(removed.mode, DisplayMode::Extend { .. }) {
                        let _ = backend.remove_virtual_output(&removed.output);
                        state.outputs.retain(|o| o.id != removed.output);
                    }
                    publish(&mut state, &sessions, &state_tx);
                    let _ = reply.send(Ok(()));
                } else {
                    let _ = reply.send(Err(DisplayError::UnknownSession(id)));
                }
            }
            Cmd::RemoveVirtualOutput { id, reply } => {
                let _ = backend.remove_virtual_output(&id);
                state.outputs.retain(|o| o.id != id);
                sessions.retain(|_, s| s.output != id);
                publish(&mut state, &sessions, &state_tx);
                let _ = reply.send(Ok(()));
            }
            Cmd::PeerDisconnected { peer, generation } => {
                open_outbound.remove(&(peer, generation));
                state.remote_screen_starts.remove(&peer);
                // Only mark sessions belonging to this exact (peer, generation) as Disconnected.
                // Never retarget another peer or disrupt another peer's active display session.
                let mut changed = false;
                for session in sessions.values_mut() {
                    if session.peer == peer && session.session_gen == generation {
                        session.state = DisplaySessionState::Disconnected;
                        changed = true;
                    }
                }
                if changed {
                    publish(&mut state, &sessions, &state_tx);
                }
            }
            Cmd::WireEvent {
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
                } if capability_name == screen::CAPABILITY_NAME
                    && capability_major == screen::CAPABILITY_MAJOR =>
                {
                    if let Ok(Some((cur_gen, session))) =
                        peers.session_for(peer, LinkPreference::QuicOnly).await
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
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == screen::START_TYPE_URL => {
                    if let Ok(start) = screen::decode_start(&payload) {
                        state.remote_screen_starts.insert(peer, start.output_id);
                        let _ = state_tx.send(state.clone());
                    }
                }
                SessionEvent::CapabilityRecord { type_url, .. }
                    if type_url == screen::STOP_TYPE_URL =>
                {
                    state.remote_screen_starts.remove(&peer);
                    let _ = state_tx.send(state.clone());
                }
                _ => {}
            },
        }
    }
}
