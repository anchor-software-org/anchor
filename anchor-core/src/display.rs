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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerDisplayInfo {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub battery_percent: u32,
    pub charging: bool,
}

impl PeerDisplayInfo {
    /// Compute a crisp Wayland compositor scale factor from the phone's logical DPI.
    /// Baseline desktop DPI is ~160 (Android mdpi = 1.0x), clamped to [1.0, 3.0]
    /// and snapped to 0.25 increments for clean Sway fractional scaling.
    pub fn recommended_scale(&self) -> f32 {
        if self.dpi == 0 {
            return 1.0;
        }
        let raw = (self.dpi as f32 / 160.0).clamp(1.0, 3.0);
        (raw * 4.0).round() / 4.0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayState {
    pub outputs: Vec<OutputInfo>,
    pub sessions: Vec<DisplaySession>,
    pub remote_screen_starts: HashMap<PeerId, String>,
    pub peer_displays: HashMap<PeerId, PeerDisplayInfo>,
    pub peer_metrics: HashMap<PeerId, CaptureMetrics>,
}

/// A phone and the output it is on, whichever side started it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayViewer {
    pub peer: PeerId,
    pub output: OutputId,
    pub state: DisplaySessionState,
}

impl DisplayState {
    /// Everyone watching a display. Use this rather than `sessions`, which only
    /// holds what the desktop started.
    pub fn viewers(&self) -> Vec<DisplayViewer> {
        let started_here = self.sessions.iter().map(|s| DisplayViewer {
            peer: s.peer,
            output: s.output.clone(),
            state: s.state.clone(),
        });
        let mut by_phone: Vec<_> = self
            .remote_screen_starts
            .iter()
            .map(|(peer, output)| DisplayViewer {
                peer: *peer,
                output: OutputId(output.clone()),
                state: DisplaySessionState::Live,
            })
            .collect();
        by_phone.sort_by_key(|v| v.peer.0);
        started_here.chain(by_phone).collect()
    }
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
    fn create_virtual_output_scaled(
        &self,
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
        _scale: Option<f32>,
    ) -> Result<OutputInfo, String> {
        self.create_virtual_output(width, height, refresh_mhz)
    }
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
    UpdateMetrics {
        peer: PeerId,
        stream_id: Option<u64>,
        metrics: Option<CaptureMetrics>,
    },
    StreamFailed {
        peer: PeerId,
        stream_id: u64,
        output_name: String,
        reason: String,
        /// Outputs capture can still see, when it stopped because its own is gone.
        remaining: Option<Vec<String>>,
    },
    CreateVirtualOutput {
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
        scale: Option<f32>,
        reply: oneshot::Sender<Result<OutputInfo, DisplayError>>,
    },
    Start {
        peer: PeerId,
        mode: DisplayMode,
        scale: Option<f32>,
        reply: oneshot::Sender<Result<DisplaySessionId, DisplayError>>,
    },
    Stop {
        id: DisplaySessionId,
        reply: oneshot::Sender<Result<(), DisplayError>>,
    },
    StopViewer {
        peer: PeerId,
        reply: oneshot::Sender<()>,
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

/// Lifecycle commands emitted by `DisplayHandle` for the platform video
/// capture/encode worker. `DisplayHandle` is the single source of truth for
/// `org.anchor.screen` protocol state (`cap_session_id`, `flow_id`, start/stop,
/// output selection, keyframe requests) — platform workers never duplicate
/// `PeersHandle` subscriptions or shadow peer maps.
#[derive(Clone)]
pub enum DisplayStreamEvent {
    Start {
        peer: PeerId,
        stream_id: u64,
        output_name: String,
        session: anchor_sdk::Session,
        cap_session_id: u64,
        flow_id: u64,
    },
    ForceKeyframe {
        peer: PeerId,
    },
    Stop {
        peer: PeerId,
    },
}

/// Cheap-to-clone actor handle for display extension & mirroring (`LinkPreference::QuicOnly`).
#[derive(Clone)]
pub struct DisplayHandle {
    cmd_tx: mpsc::Sender<Cmd>,
    state_rx: watch::Receiver<DisplayState>,
    stream_tx: broadcast::Sender<DisplayStreamEvent>,
}

impl DisplayHandle {
    pub fn spawn(peers: PeersHandle, backend: Box<dyn OutputBackend>) -> Self {
        let initial = DisplayState {
            outputs: backend.list_outputs(),
            sessions: Vec::new(),
            remote_screen_starts: HashMap::new(),
            peer_displays: HashMap::new(),
            peer_metrics: HashMap::new(),
        };
        let (cmd_tx, cmd_rx) = mpsc::channel(128);
        let (state_tx, state_rx) = watch::channel(initial.clone());
        let (stream_tx, _) = broadcast::channel(64);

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

        tokio::spawn(run_display_actor(
            peers,
            backend,
            initial,
            cmd_rx,
            state_tx,
            stream_tx.clone(),
        ));

        Self {
            cmd_tx,
            state_rx,
            stream_tx,
        }
    }

    pub fn subscribe_stream_events(&self) -> broadcast::Receiver<DisplayStreamEvent> {
        self.stream_tx.subscribe()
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

    pub fn update_metrics(&self, peer: PeerId, metrics: Option<CaptureMetrics>) {
        let _ = self.cmd_tx.try_send(Cmd::UpdateMetrics {
            peer,
            stream_id: None,
            metrics,
        });
    }

    pub fn update_metrics_for_stream(
        &self,
        peer: PeerId,
        stream_id: u64,
        metrics: Option<CaptureMetrics>,
    ) {
        let _ = self.cmd_tx.try_send(Cmd::UpdateMetrics {
            peer,
            stream_id: Some(stream_id),
            metrics,
        });
    }

    pub fn report_stream_failed(
        &self,
        peer: PeerId,
        stream_id: u64,
        output_name: String,
        reason: String,
    ) {
        let _ = self.cmd_tx.try_send(Cmd::StreamFailed {
            peer,
            stream_id,
            output_name,
            reason,
            remaining: None,
        });
    }

    /// Capture lost its output. Moves the phone to one of `remaining`, or fails
    /// the stream if none can be used.
    pub fn report_output_vanished(
        &self,
        peer: PeerId,
        stream_id: u64,
        output_name: String,
        reason: String,
        remaining: Vec<String>,
    ) {
        let _ = self.cmd_tx.try_send(Cmd::StreamFailed {
            peer,
            stream_id,
            output_name,
            reason,
            remaining: Some(remaining),
        });
    }

    /// Bind an output (or newly created virtual display) exclusively to `peer`.
    /// Uses `LinkPreference::QuicOnly` and verifies the peer advertises `org.anchor.screen`.
    pub async fn start_session(
        &self,
        peer: PeerId,
        mode: DisplayMode,
    ) -> Result<DisplaySessionId, DisplayError> {
        self.start_session_with_scale(peer, mode, None).await
    }

    /// Same as `start_session`, with an optional Wayland compositor scale factor
    /// (e.g. matching a phone's DPI when creating a virtual `Extend` output).
    pub async fn start_session_with_scale(
        &self,
        peer: PeerId,
        mode: DisplayMode,
        scale: Option<f32>,
    ) -> Result<DisplaySessionId, DisplayError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::Start {
                peer,
                mode,
                scale,
                reply: tx,
            })
            .await
            .map_err(|_| DisplayError::Closed)?;
        rx.await.map_err(|_| DisplayError::Closed)?
    }

    /// Create a standalone virtual display (e.g. Sway `HEADLESS-N`) with optional DPI scale.
    pub async fn create_virtual_output(
        &self,
        width: u32,
        height: u32,
        refresh_mhz: Option<u32>,
        scale: Option<f32>,
    ) -> Result<OutputInfo, DisplayError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::CreateVirtualOutput {
                width,
                height,
                refresh_mhz,
                scale,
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

    /// Stop whatever `peer` is watching, whichever side started it.
    pub async fn stop_viewer(&self, peer: PeerId) -> Result<(), DisplayError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::StopViewer { peer, reply: tx })
            .await
            .map_err(|_| DisplayError::Closed)?;
        rx.await.map_err(|_| DisplayError::Closed)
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
    stream_tx: broadcast::Sender<DisplayStreamEvent>,
) {
    let ids = IdGen::new();
    let stream_ids = IdGen::new();
    let mut sessions: HashMap<DisplaySessionId, DisplaySession> = HashMap::new();
    let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
    let mut flow_ids: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
    let mut selected_outputs: HashMap<PeerId, String> = HashMap::new();
    let mut active_streams: HashMap<PeerId, (SessionGen, u64)> = HashMap::new();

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
                if state.outputs == outputs {
                    continue;
                }
                let contains_output = |name: &str| {
                    outputs.iter().any(|o| o.name == name || o.id.0 == name)
                };

                selected_outputs.retain(|_, out| contains_output(out));

                let mut watchers: Vec<PeerId> = sessions
                    .values()
                    .filter(|s| s.state == DisplaySessionState::Live)
                    .map(|s| s.peer)
                    .chain(state.remote_screen_starts.keys().copied())
                    .collect();
                watchers.sort_by_key(|p| p.0);
                watchers.dedup();

                let mut peers_to_notify = Vec::new();
                for peer in watchers {
                    if active_output(&state, &sessions, peer).is_none_or(contains_output) {
                        continue;
                    }
                    // Keep the phone watching something if any monitor is left.
                    if let Some(next) =
                        fallback_output(&outputs, &state, &sessions, selected_outputs.get(&peer), peer)
                    {
                        retarget_peer(&mut state, &mut sessions, peer, &next);
                        if let Some((generation, session)) =
                            peers.session_for(peer, LinkPreference::QuicOnly).await.ok().flatten()
                            && let (Some(&cid), Some(&flow_id)) = (
                                open_outbound.get(&(peer, generation)),
                                flow_ids.get(&(peer, generation)),
                            )
                        {
                            let stream_id = stream_ids.next();
                            active_streams.insert(peer, (generation, stream_id));
                            let _ = stream_tx.send(DisplayStreamEvent::Start {
                                peer,
                                stream_id,
                                output_name: next,
                                session,
                                cap_session_id: cid,
                                flow_id,
                            });
                        }
                        continue;
                    }
                    let mut generation = None;
                    for s in sessions.values_mut() {
                        if s.peer == peer && s.state == DisplaySessionState::Live {
                            s.state = DisplaySessionState::Error("output unplugged".into());
                            s.metrics = None;
                            generation = Some(s.session_gen);
                        }
                    }
                    state.remote_screen_starts.remove(&peer);
                    state.peer_metrics.remove(&peer);
                    active_streams.remove(&peer);
                    peers_to_notify.push((peer, generation));
                }

                state.outputs = outputs;
                publish(&mut state, &sessions, &state_tx);

                for (peer, maybe_gen) in peers_to_notify {
                    let _ = stream_tx.send(DisplayStreamEvent::Stop { peer });
                    if let Ok(Some((cur_gen, session))) =
                        peers.session_for(peer, LinkPreference::QuicOnly).await
                        && maybe_gen.is_none_or(|g| g == cur_gen)
                        && let Some(&cid) = open_outbound.get(&(peer, cur_gen))
                    {
                        send_screen_stop_and_idle(&session, cid).await;
                    }
                }

                broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
            }
            Cmd::UpdateMetrics {
                peer,
                stream_id,
                metrics,
            } => {
                if let Some(sid) = stream_id
                    && !active_streams
                        .get(&peer)
                        .is_some_and(|(_, active_sid)| *active_sid == sid)
                {
                    continue;
                }
                if let Some(m) = metrics {
                    state.peer_metrics.insert(peer, m.clone());
                    for s in sessions.values_mut() {
                        if s.peer == peer && s.state == DisplaySessionState::Live {
                            s.metrics = Some(m.clone());
                        }
                    }
                } else {
                    state.peer_metrics.remove(&peer);
                    for s in sessions.values_mut() {
                        if s.peer == peer {
                            s.metrics = None;
                        }
                    }
                }
                publish(&mut state, &sessions, &state_tx);
            }
            Cmd::StreamFailed {
                peer,
                stream_id,
                output_name,
                reason,
                remaining,
            } => {
                let Some(&(active_gen, active_sid)) = active_streams.get(&peer) else {
                    continue;
                };
                if active_sid != stream_id {
                    continue;
                }
                // Capture can notice an unplug before the output list does. Only
                // outputs we listed count, so a bad name still fails.
                if let Some(remaining) = remaining
                    && state.outputs.iter().any(|o| o.name == output_name)
                    && active_output(&state, &sessions, peer) == Some(output_name.as_str())
                {
                    let usable: Vec<OutputInfo> = state
                        .outputs
                        .iter()
                        .filter(|o| o.name != output_name && remaining.contains(&o.name))
                        .cloned()
                        .collect();
                    if let Some(next) =
                        fallback_output(&usable, &state, &sessions, selected_outputs.get(&peer), peer)
                        && let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::QuicOnly).await
                        && cur_gen == active_gen
                        && let (Some(&cid), Some(&flow_id)) = (
                            open_outbound.get(&(peer, cur_gen)),
                            flow_ids.get(&(peer, cur_gen)),
                        )
                    {
                        retarget_peer(&mut state, &mut sessions, peer, &next);
                        let new_id = stream_ids.next();
                        active_streams.insert(peer, (cur_gen, new_id));
                        let _ = stream_tx.send(DisplayStreamEvent::Start {
                            peer,
                            stream_id: new_id,
                            output_name: next.clone(),
                            session: session.clone(),
                            cap_session_id: cid,
                            flow_id,
                        });
                        send_screen_status_to_peer(&session, cid, &state.outputs, true, &next).await;
                        publish(&mut state, &sessions, &state_tx);
                        continue;
                    }
                }
                active_streams.remove(&peer);
                state.remote_screen_starts.remove(&peer);
                state.peer_metrics.remove(&peer);
                let _ = stream_tx.send(DisplayStreamEvent::Stop { peer });
                for s in sessions.values_mut() {
                    if s.peer == peer
                        && s.session_gen == active_gen
                        && s.state == DisplaySessionState::Live
                        && (output_name.is_empty() || s.output.0 == output_name)
                    {
                        s.state = DisplaySessionState::Error(reason.clone());
                        s.metrics = None;
                    }
                }
                if let Ok(Some((cur_gen, session))) =
                    peers.session_for(peer, LinkPreference::QuicOnly).await
                    && cur_gen == active_gen
                    && let Some(&cid) = open_outbound.get(&(peer, cur_gen))
                {
                    send_screen_stop_and_idle(&session, cid).await;
                }
                publish(&mut state, &sessions, &state_tx);
            }
            Cmd::CreateVirtualOutput {
                width,
                height,
                refresh_mhz,
                scale,
                reply,
            } => match backend.create_virtual_output_scaled(width, height, refresh_mhz, scale) {
                Ok(info) => {
                    state.outputs.push(info.clone());
                    broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                    let _ = state_tx.send(state.clone());
                    let _ = reply.send(Ok(info));
                }
                Err(err) => {
                    let _ = reply.send(Err(DisplayError::UnknownOutput(err)));
                }
            },
            Cmd::Start {
                peer,
                mode,
                scale,
                reply,
            } => {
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

                let mut outputs_changed = false;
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
                    } => match backend.create_virtual_output_scaled(*width, *height, *refresh_mhz, scale) {
                        Ok(info) => {
                            let id = info.id.clone();
                            state.outputs.push(info);
                            outputs_changed = true;
                            id
                        }
                        Err(err) => {
                            let _ = reply.send(Err(DisplayError::UnknownOutput(err)));
                            continue;
                        }
                    },
                };

                // A peer can only display one active stream at a time: evict any prior
                // session on this peer (and unplug its old virtual output if unused).
                let old_ids: Vec<DisplaySessionId> = sessions
                    .iter()
                    .filter(|(_, s)| s.peer == peer)
                    .map(|(sid, _)| *sid)
                    .collect();
                for old_id in old_ids {
                    if let Some(old) = sessions.remove(&old_id)
                        && matches!(old.mode, DisplayMode::Extend { .. })
                        && old.output != output_id
                        && !sessions.values().any(|s| s.state == DisplaySessionState::Live && s.output == old.output)
                        && !state.remote_screen_starts.values().any(|o| *o == old.output.0)
                    {
                        let _ = backend.remove_virtual_output(&old.output);
                        state.outputs.retain(|o| o.id != old.output);
                        outputs_changed = true;
                    }
                }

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
                    if let Some(&flow_id) = flow_ids.get(&(peer, session_gen)) {
                        let stream_id = stream_ids.next();
                        active_streams.insert(peer, (session_gen, stream_id));
                        let _ = stream_tx.send(DisplayStreamEvent::Start {
                            peer,
                            stream_id,
                            output_name: output_id.0.clone(),
                            session: session.clone(),
                            cap_session_id: cid,
                            flow_id,
                        });
                    }
                    // Broadcast updated output list (if virtual output added/evicted) + Streaming status
                    // so connected phones immediately reflect the PC's streaming state.
                    if outputs_changed {
                        broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                    } else {
                        send_output_list_to_peer(&session, cid, &state.outputs).await;
                    }
                    send_screen_status_to_peer(
                        &session,
                        cid,
                        &state.outputs,
                        true,
                        &output_id.0,
                    )
                    .await;
                } else if outputs_changed {
                    broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                }

                // One view per phone: this replaces anything the phone started.
                state.remote_screen_starts.remove(&peer);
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
                    state.remote_screen_starts.remove(&removed.peer);
                    state.peer_metrics.remove(&removed.peer);
                    active_streams.remove(&removed.peer);
                    if let Some(&cid) = open_outbound.get(&(removed.peer, removed.session_gen))
                        && let Ok(Some((cur_gen, session))) =
                            peers.session_for(removed.peer, LinkPreference::QuicOnly).await
                        && cur_gen == removed.session_gen
                    {
                        send_screen_stop_and_idle(&session, cid).await;
                    }
                    let _ = stream_tx.send(DisplayStreamEvent::Stop { peer: removed.peer });
                    if matches!(removed.mode, DisplayMode::Extend { .. })
                        && !sessions
                            .values()
                            .any(|s| s.state == DisplaySessionState::Live && s.output == removed.output)
                        && !state
                            .remote_screen_starts
                            .values()
                            .any(|o| *o == removed.output.0)
                    {
                        let _ = backend.remove_virtual_output(&removed.output);
                        state.outputs.retain(|o| o.id != removed.output);
                        broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                    }
                    publish(&mut state, &sessions, &state_tx);
                    let _ = reply.send(Ok(()));
                } else {
                    let _ = reply.send(Err(DisplayError::UnknownSession(id)));
                }
            }
            Cmd::StopViewer { peer, reply } => {
                state.remote_screen_starts.remove(&peer);
                state.peer_metrics.remove(&peer);
                active_streams.remove(&peer);
                let _ = stream_tx.send(DisplayStreamEvent::Stop { peer });
                let outputs_changed =
                    drop_peer_sessions(&mut state, &mut sessions, backend.as_ref(), peer);
                if let Ok(Some((cur_gen, session))) =
                    peers.session_for(peer, LinkPreference::QuicOnly).await
                    && let Some(&cid) = open_outbound.get(&(peer, cur_gen))
                {
                    send_screen_stop_and_idle(&session, cid).await;
                }
                if outputs_changed {
                    broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                }
                publish(&mut state, &sessions, &state_tx);
                let _ = reply.send(());
            }
            Cmd::RemoveVirtualOutput { id, reply } => {
                // Collect every peer actively streaming this output (either via a desktop-created
                // DisplaySession or via a phone-initiated remote_screen_start). A phone that only
                // picked it earlier may be watching something else.
                let mut affected_peers: Vec<(PeerId, Option<SessionGen>)> = Vec::new();
                let mut removed_session_ids = Vec::new();
                for (sid, s) in &sessions {
                    if s.output == id {
                        removed_session_ids.push(*sid);
                        affected_peers.push((s.peer, Some(s.session_gen)));
                    }
                }
                for sid in removed_session_ids {
                    sessions.remove(&sid);
                }
                for (peer, start_out) in &state.remote_screen_starts {
                    if *start_out == id.0 && !affected_peers.iter().any(|(p, _)| p == peer) {
                        affected_peers.push((*peer, None));
                    }
                }
                selected_outputs.retain(|_, out| *out != id.0);

                // Stop the screencopy/encoder worker and notify every affected phone BEFORE
                // unplugging the virtual output so neither side keeps streaming a dead output.
                for (peer, maybe_gen) in affected_peers {
                    state.remote_screen_starts.remove(&peer);
                    state.peer_metrics.remove(&peer);
                    active_streams.remove(&peer);
                    let _ = stream_tx.send(DisplayStreamEvent::Stop { peer });
                    if let Ok(Some((cur_gen, session))) =
                        peers.session_for(peer, LinkPreference::QuicOnly).await
                        && maybe_gen.is_none_or(|g| g == cur_gen)
                        && let Some(&cid) = open_outbound.get(&(peer, cur_gen))
                    {
                        send_screen_stop_and_idle(&session, cid).await;
                    }
                }

                let _ = backend.remove_virtual_output(&id);
                state.outputs.retain(|o| o.id != id);
                // Refresh output list on every connected screen capability so phones drop the removed output.
                broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                publish(&mut state, &sessions, &state_tx);
                let _ = reply.send(Ok(()));
            }
            Cmd::PeerDisconnected { peer, generation } => {
                open_outbound.remove(&(peer, generation));
                flow_ids.remove(&(peer, generation));

                let has_newer_gen = open_outbound.keys().any(|(p, g)| *p == peer && *g != generation)
                    || active_streams
                        .get(&peer)
                        .is_some_and(|(g, _)| *g != generation);

                if active_streams
                    .get(&peer)
                    .is_some_and(|(g, _)| *g == generation)
                {
                    active_streams.remove(&peer);
                    let _ = stream_tx.send(DisplayStreamEvent::Stop { peer });
                }

                let mut changed = false;
                if !has_newer_gen {
                    selected_outputs.remove(&peer);
                    if state.remote_screen_starts.remove(&peer).is_some() {
                        changed = true;
                    }
                    if state.peer_metrics.remove(&peer).is_some() {
                        changed = true;
                    }
                }

                // Only mark sessions belonging to this exact (peer, generation) as Disconnected.
                // Never retarget another peer or disrupt another peer's active display session.
                let mut extend_outputs_to_check: Vec<OutputId> = Vec::new();
                for session in sessions.values_mut() {
                    if session.peer == peer && session.session_gen == generation {
                        if session.state != DisplaySessionState::Disconnected {
                            session.state = DisplaySessionState::Disconnected;
                            session.metrics = None;
                            changed = true;
                        }
                        if matches!(session.mode, DisplayMode::Extend { .. }) {
                            extend_outputs_to_check.push(session.output.clone());
                        }
                    }
                }

                // Unplug any Extend virtual output owned by the disconnected session
                // if no other Live session or remote_screen_starts uses it.
                let mut outputs_changed = false;
                for out_id in extend_outputs_to_check {
                    let still_in_use = sessions
                        .values()
                        .any(|s| s.state == DisplaySessionState::Live && s.output == out_id)
                        || state.remote_screen_starts.values().any(|o| *o == out_id.0);
                    if !still_in_use && state.outputs.iter().any(|o| o.id == out_id) {
                        let _ = backend.remove_virtual_output(&out_id);
                        state.outputs.retain(|o| o.id != out_id);
                        outputs_changed = true;
                    }
                }

                if outputs_changed {
                    broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                    changed = true;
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
                        // Immediately publish available desktop outputs + current streaming status.
                        send_output_list_to_peer(&session, capability_session_id, &state.outputs)
                            .await;
                        let active_out = active_output(&state, &sessions, peer);
                        send_screen_status_to_peer(
                            &session,
                            capability_session_id,
                            &state.outputs,
                            active_out.is_some(),
                            active_out.unwrap_or(""),
                        )
                        .await;
                    }
                }
                SessionEvent::DatagramFlowOpenRequested {
                    flow_id,
                    payload_type_url,
                    ..
                } if payload_type_url == screen::FRAME_TYPE_URL => {
                    flow_ids.insert((peer, generation), flow_id);
                    // If a display session or remote start is already active for this peer,
                    // start streaming immediately on the newly opened datagram flow.
                    let desired_out = sessions
                        .values()
                        .find(|s| s.peer == peer && s.state == DisplaySessionState::Live)
                        .map(|s| s.output.0.clone())
                        .or_else(|| state.remote_screen_starts.get(&peer).cloned());
                    if let Some(output_name) = desired_out
                        && let Some(&cid) = open_outbound.get(&(peer, generation))
                        && let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::QuicOnly).await
                        && cur_gen == generation
                    {
                        let resolved = if output_name.is_empty() {
                            selected_outputs
                                .get(&peer)
                                .cloned()
                                .or_else(|| state.outputs.first().map(|o| o.name.clone()))
                                .unwrap_or_default()
                        } else {
                            output_name
                        };
                        let stream_id = stream_ids.next();
                        active_streams.insert(peer, (generation, stream_id));
                        let _ = stream_tx.send(DisplayStreamEvent::Start {
                            peer,
                            stream_id,
                            output_name: resolved,
                            session,
                            cap_session_id: cid,
                            flow_id,
                        });
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == screen::START_TYPE_URL => {
                    if let Ok(start) = screen::decode_start(&payload) {
                        let current = active_output(&state, &sessions, peer).map(str::to_string);
                        let resolved = if start.output_id.is_empty()
                            && let Some(current) = current.clone()
                        {
                            current
                        } else if !start.output_id.is_empty() {
                            // Unknown names pass through: capture waits briefly for a
                            // new output, then reports the failure to the phone.
                            resolve_output(&state.outputs, &start.output_id)
                                .unwrap_or(start.output_id)
                        } else {
                            selected_outputs
                                .get(&peer)
                                .cloned()
                                .or_else(|| state.outputs.first().map(|o| o.name.clone()))
                                .unwrap_or_default()
                        };
                        // One view per phone: this replaces anything the desktop
                        // started, unless it is the same output.
                        if current.as_deref() != Some(resolved.as_str())
                            || state.remote_screen_starts.contains_key(&peer)
                        {
                            state.remote_screen_starts.insert(peer, resolved.clone());
                            if drop_peer_sessions(&mut state, &mut sessions, backend.as_ref(), peer) {
                                broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                            }
                        }
                        publish(&mut state, &sessions, &state_tx);
                        if let (Some(&cid), Some(&flow_id)) = (
                            open_outbound.get(&(peer, generation)),
                            flow_ids.get(&(peer, generation)),
                        ) && let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::QuicOnly).await
                            && cur_gen == generation
                        {
                            let stream_id = stream_ids.next();
                            active_streams.insert(peer, (generation, stream_id));
                            let _ = stream_tx.send(DisplayStreamEvent::Start {
                                peer,
                                stream_id,
                                output_name: resolved.clone(),
                                session: session.clone(),
                                cap_session_id: cid,
                                flow_id,
                            });
                            send_screen_status_to_peer(
                                &session,
                                cid,
                                &state.outputs,
                                true,
                                &resolved,
                            )
                            .await;
                        }
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == screen::SELECT_OUTPUT_TYPE_URL => {
                    if let Ok(sel) = screen::decode_select_output(&payload) {
                        let Some(resolved) = resolve_output(&state.outputs, &sel.output_id) else {
                            // The phone picked from an outdated list. Keep what it is
                            // watching and send it the current outputs.
                            if let Some(&cid) = open_outbound.get(&(peer, generation))
                                && let Ok(Some((cur_gen, session))) =
                                    peers.session_for(peer, LinkPreference::QuicOnly).await
                                && cur_gen == generation
                            {
                                let active = active_output(&state, &sessions, peer);
                                send_output_list_to_peer(&session, cid, &state.outputs).await;
                                send_screen_status_to_peer(
                                    &session,
                                    cid,
                                    &state.outputs,
                                    active.is_some(),
                                    active.unwrap_or(""),
                                )
                                .await;
                            }
                            continue;
                        };
                        {
                            selected_outputs.insert(peer, resolved.clone());
                            let mut updated_session = false;
                            let mut outputs_changed = false;
                            let mut to_unplug = Vec::new();
                            for s in sessions.values_mut() {
                                if s.peer == peer && s.state == DisplaySessionState::Live {
                                    if matches!(s.mode, DisplayMode::Extend { .. })
                                        && s.output.0 != resolved
                                    {
                                        to_unplug.push(s.output.clone());
                                        s.mode = DisplayMode::Mirror {
                                            output: OutputId(resolved.clone()),
                                        };
                                    }
                                    s.output = OutputId(resolved.clone());
                                    updated_session = true;
                                }
                            }
                            for old_out in to_unplug {
                                if !sessions
                                    .values()
                                    .any(|s| s.state == DisplaySessionState::Live && s.output == old_out)
                                    && !state
                                        .remote_screen_starts
                                        .values()
                                        .any(|o| *o == old_out.0)
                                {
                                    let _ = backend.remove_virtual_output(&old_out);
                                    state.outputs.retain(|o| o.id != old_out);
                                    outputs_changed = true;
                                }
                            }
                            if state.remote_screen_starts.contains_key(&peer) {
                                state.remote_screen_starts.insert(peer, resolved.clone());
                                updated_session = true;
                            }
                            if outputs_changed {
                                broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                            }
                            if updated_session || outputs_changed {
                                publish(&mut state, &sessions, &state_tx);
                            }
                            let is_active = state.remote_screen_starts.contains_key(&peer)
                                || sessions.values().any(|s| {
                                    s.peer == peer && s.state == DisplaySessionState::Live
                                });
                            if is_active
                                && let (Some(&cid), Some(&flow_id)) = (
                                    open_outbound.get(&(peer, generation)),
                                    flow_ids.get(&(peer, generation)),
                                )
                                && let Ok(Some((cur_gen, session))) =
                                    peers.session_for(peer, LinkPreference::QuicOnly).await
                                && cur_gen == generation
                            {
                                let stream_id = stream_ids.next();
                                active_streams.insert(peer, (generation, stream_id));
                                let _ = stream_tx.send(DisplayStreamEvent::Start {
                                    peer,
                                    stream_id,
                                    output_name: resolved.clone(),
                                    session: session.clone(),
                                    cap_session_id: cid,
                                    flow_id,
                                });
                                send_screen_status_to_peer(
                                    &session,
                                    cid,
                                    &state.outputs,
                                    true,
                                    &resolved,
                                )
                                .await;
                            }
                        }
                    }
                }
                SessionEvent::CapabilityRecord { type_url, .. }
                    if type_url == screen::REQUEST_KEYFRAME_TYPE_URL =>
                {
                    let _ = stream_tx.send(DisplayStreamEvent::ForceKeyframe { peer });
                }
                SessionEvent::CapabilityRecord { type_url, .. }
                    if type_url == screen::STOP_TYPE_URL =>
                {
                    state.remote_screen_starts.remove(&peer);
                    active_streams.remove(&peer);
                    // Also stop any desktop-initiated sessions targeting this peer.
                    let removed_ids: Vec<DisplaySessionId> = sessions
                        .iter()
                        .filter(|(_, s)| s.peer == peer)
                        .map(|(&id, _)| id)
                        .collect();
                    let mut outputs_changed = false;
                    for id in removed_ids {
                        if let Some(removed) = sessions.remove(&id)
                            && matches!(removed.mode, DisplayMode::Extend { .. })
                            && !sessions
                                .values()
                                .any(|s| s.state == DisplaySessionState::Live && s.output == removed.output)
                            && !state
                                .remote_screen_starts
                                .values()
                                .any(|o| *o == removed.output.0)
                        {
                            let _ = backend.remove_virtual_output(&removed.output);
                            state.outputs.retain(|o| o.id != removed.output);
                            outputs_changed = true;
                        }
                    }
                    state.peer_metrics.remove(&peer);
                    if outputs_changed {
                        broadcast_output_list(&peers, &open_outbound, &state, &sessions).await;
                    }
                    publish(&mut state, &sessions, &state_tx);
                    let _ = stream_tx.send(DisplayStreamEvent::Stop { peer });
                    // Always acknowledge ScreenStop with ScreenStatus(Idle) so the
                    // requesting device transitions cleanly out of "Stopping…" -> "Ready".
                    if let Some(&cid) = open_outbound.get(&(peer, generation))
                        && let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::QuicOnly).await
                        && cur_gen == generation
                    {
                        let idle_bytes = screen::encode_status(screen::ScreenStatus {
                            state: v2::capabilities::screen::ScreenState::Stopped as i32,
                            output_id: String::new(),
                            width: 0,
                            height: 0,
                            fps: 0,
                            bitrate_kbps: 0,
                        });
                        let _ = session
                            .send_record(cid, screen::STATUS_TYPE_URL, idle_bytes)
                            .await;
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == anchor_sdk::device::STATE_TYPE_URL => {
                    if let Ok(dev) = anchor_sdk::device::decode_state(&payload) {
                        state.peer_displays.insert(
                            peer,
                            PeerDisplayInfo {
                                width: dev.display_width,
                                height: dev.display_height,
                                dpi: dev.display_dpi,
                                battery_percent: dev.battery_percent,
                                charging: dev.charging,
                            },
                        );
                        let _ = state_tx.send(state.clone());
                    }
                }
                _ => {}
            },
        }
    }
}

/// Name of the output a phone means: an exact name, or a position in the last
/// list it was sent (older phones and iPads).
fn resolve_output(outputs: &[OutputInfo], wanted: &str) -> Option<String> {
    outputs
        .iter()
        .find(|o| o.name == wanted || o.id.0 == wanted)
        .or_else(|| wanted.parse::<usize>().ok().and_then(|idx| outputs.get(idx)))
        .map(|o| o.name.clone())
}

/// Output `peer` is currently watching, whichever side started it.
fn active_output<'a>(
    state: &'a DisplayState,
    sessions: &'a HashMap<DisplaySessionId, DisplaySession>,
    peer: PeerId,
) -> Option<&'a str> {
    sessions
        .values()
        .find(|s| s.peer == peer && s.state == DisplaySessionState::Live)
        .map(|s| s.output.0.as_str())
        .or_else(|| state.remote_screen_starts.get(&peer).map(String::as_str))
}

/// Where to move `peer` when the output it watches disappears: its own pick,
/// then a real monitor, then a virtual one nobody extends onto. `None` when
/// nothing suits, or when the peer was a second screen rather than a mirror.
fn fallback_output(
    available: &[OutputInfo],
    state: &DisplayState,
    sessions: &HashMap<DisplaySessionId, DisplaySession>,
    picked: Option<&String>,
    peer: PeerId,
) -> Option<String> {
    let live = |s: &&DisplaySession| s.state == DisplaySessionState::Live;
    let extends = |s: &DisplaySession| matches!(s.mode, DisplayMode::Extend { .. });
    if sessions.values().filter(live).any(|s| s.peer == peer && extends(s)) {
        return None;
    }
    let free = |o: &&OutputInfo| {
        !sessions.values().filter(live).any(|s| extends(s) && s.output == o.id)
    };
    let current = active_output(state, sessions, peer);
    let candidates = || available.iter().filter(free).filter(|o| Some(o.name.as_str()) != current);
    candidates()
        .find(|o| Some(&o.name) == picked)
        .or_else(|| candidates().find(|o| !o.is_virtual))
        .or_else(|| candidates().next())
        .map(|o| o.name.clone())
}

/// Forget the sessions the desktop started for `peer` and unplug virtual outputs
/// nobody else is watching. Returns whether the output list changed.
fn drop_peer_sessions(
    state: &mut DisplayState,
    sessions: &mut HashMap<DisplaySessionId, DisplaySession>,
    backend: &dyn OutputBackend,
    peer: PeerId,
) -> bool {
    let mut extended = Vec::new();
    sessions.retain(|_, s| {
        if s.peer == peer && matches!(s.mode, DisplayMode::Extend { .. }) {
            extended.push(s.output.clone());
        }
        s.peer != peer
    });
    let mut changed = false;
    for output in extended {
        let in_use = sessions
            .values()
            .any(|s| s.state == DisplaySessionState::Live && s.output == output)
            || state.remote_screen_starts.values().any(|o| *o == output.0);
        if !in_use && state.outputs.iter().any(|o| o.id == output) {
            let _ = backend.remove_virtual_output(&output);
            state.outputs.retain(|o| o.id != output);
            changed = true;
        }
    }
    changed
}

/// Point everything `peer` is watching at `output`.
fn retarget_peer(
    state: &mut DisplayState,
    sessions: &mut HashMap<DisplaySessionId, DisplaySession>,
    peer: PeerId,
    output: &str,
) {
    let id = OutputId(output.to_string());
    for s in sessions.values_mut() {
        if s.peer == peer && s.state == DisplaySessionState::Live {
            s.output = id.clone();
            s.mode = DisplayMode::Mirror { output: id.clone() };
            s.metrics = None;
        }
    }
    if let Some(start) = state.remote_screen_starts.get_mut(&peer) {
        *start = output.to_string();
    }
    state.peer_metrics.remove(&peer);
}

/// Send every phone the outputs. Positions may have shifted, so phones that are
/// watching one are also told its new position.
async fn broadcast_output_list(
    peers: &PeersHandle,
    open_outbound: &HashMap<(PeerId, SessionGen), u64>,
    state: &DisplayState,
    sessions: &HashMap<DisplaySessionId, DisplaySession>,
) {
    let outputs = &state.outputs;
    for (&(peer, cur_gen), &cid) in open_outbound {
        if let Ok(Some((live_gen, session))) =
            peers.session_for(peer, LinkPreference::QuicOnly).await
            && live_gen == cur_gen
        {
            send_output_list_to_peer(&session, cid, outputs).await;
            if let Some(active) = active_output(state, sessions, peer)
                && outputs.iter().any(|o| o.name == active || o.id.0 == active)
            {
                send_screen_status_to_peer(&session, cid, outputs, true, active).await;
            }
        }
    }
}

async fn send_screen_stop_and_idle(session: &anchor_sdk::Session, cap_session_id: u64) {
    let stop_bytes = v2::capabilities::screen::ScreenStop {}.encode_to_vec();
    let _ = session
        .send_record(cap_session_id, screen::STOP_TYPE_URL, stop_bytes)
        .await;
    let idle_bytes = screen::encode_status(screen::ScreenStatus {
        state: v2::capabilities::screen::ScreenState::Stopped as i32,
        output_id: String::new(),
        width: 0,
        height: 0,
        fps: 0,
        bitrate_kbps: 0,
    });
    let _ = session
        .send_record(cap_session_id, screen::STATUS_TYPE_URL, idle_bytes)
        .await;
}

async fn send_output_list_to_peer(
    session: &anchor_sdk::Session,
    cap_session_id: u64,
    outputs: &[OutputInfo],
) {
    let outs: Vec<screen::ScreenOutput> = outputs
        .iter()
        .enumerate()
        .map(|(i, o)| screen::ScreenOutput {
            output_id: i.to_string(),
            display_name: o.name.clone(),
            width: o.width,
            height: o.height,
            refresh_millihz: o.refresh_mhz,
        })
        .collect();
    let _ = session
        .send_record(
            cap_session_id,
            screen::OUTPUT_LIST_TYPE_URL,
            screen::encode_output_list(outs),
        )
        .await;
}

async fn send_screen_status_to_peer(
    session: &anchor_sdk::Session,
    cap_session_id: u64,
    outputs: &[OutputInfo],
    streaming: bool,
    output_name: &str,
) {
    let (idx, width, height) = if streaming && !output_name.is_empty() {
        outputs
            .iter()
            .enumerate()
            .find(|(_, o)| o.name == output_name || o.id.0 == output_name)
            .map(|(i, o)| (i.to_string(), o.width, o.height))
            .unwrap_or_else(|| (String::new(), 0, 0))
    } else {
        (String::new(), 0, 0)
    };
    let payload = screen::encode_status(screen::ScreenStatus {
        state: if streaming {
            v2::capabilities::screen::ScreenState::Streaming as i32
        } else {
            v2::capabilities::screen::ScreenState::Stopped as i32
        },
        output_id: idx,
        width: if streaming { width } else { 0 },
        height: if streaming { height } else { 0 },
        fps: if streaming { 60 } else { 0 },
        bitrate_kbps: if streaming { 15_000 } else { 0 },
    });
    let _ = session
        .send_record(cap_session_id, screen::STATUS_TYPE_URL, payload)
        .await;
}
