//! `DisplayHandle`: independent per-peer display extension and mirroring
//! sessions (`OutputId -> PeerId`), replacing the legacy global streaming toggle.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent, SessionGen, screen, v2};
use prost::Message as _;
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::outbox::{Channel, Outbox};
use crate::types::{DisplaySessionId, IdGen, OutputId};

/// How long a device may take to say it got a request to start.
const START_ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// How long it may then take to show the picture. Longer than the device's own limit.
const START_TIMEOUT: Duration = Duration::from_secs(45);
/// How long a new capture may take to send its first frame once the device is ready.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(10);
const CAPTURE_END_TIMEOUT: Duration = Duration::from_secs(5);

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

impl DisplayState {
    /// The output `peer` is being shown, if any.
    pub fn streamed_output(&self, peer: PeerId) -> Option<&OutputInfo> {
        let name = self
            .sessions
            .iter()
            .find(|s| s.peer == peer && s.state == DisplaySessionState::Live)
            .map(|s| s.output.0.as_str())
            .or_else(|| self.remote_screen_starts.get(&peer).map(String::as_str))?;
        self.outputs.iter().find(|o| o.name == name || o.id.0 == name)
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DisplayError {
    #[error("peer is not connected on a QUIC link")]
    PeerNotConnected,
    #[error("peer did not open the screen capability")]
    CapabilityUnavailable,
    #[error("output {0} does not exist")]
    UnknownOutput(String),
    #[error("display session {0:?} not found")]
    UnknownSession(DisplaySessionId),
    #[error("the screen is still being captured")]
    StillCapturing,
    #[error("display service shut down")]
    Closed,
}

/// Why [`DisplayHandle::start_on_device`] didn't end with a picture on the device.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum StartOnDeviceError {
    #[error("not connected")]
    NotConnected,
    #[error("no display is called {0}")]
    UnknownOutput(String),
    /// Versions that can't be asked ignore the request.
    #[error("no answer")]
    NoAnswer,
    /// The device shows a notification that starts the stream when tapped.
    #[error("needs a tap")]
    NeedsTap,
    /// The device may neither open its screen nor show a notification.
    #[error("must be opened by hand")]
    Blocked,
    #[error("stopped before it started")]
    Stopped,
    #[error("no picture arrived")]
    NoPicture,
    #[error("disconnected")]
    Disconnected,
    #[error("{0}")]
    Failed(String),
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
        metrics: Option<CaptureMetrics>,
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
    /// The device can show it, so the stream can start.
    StartOpened {
        peer: PeerId,
        session_gen: SessionGen,
        channel: Channel,
        mode: DisplayMode,
        scale: Option<f32>,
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
    /// `peer` streams this output now, or the next time it starts.
    SelectOutput {
        peer: PeerId,
        generation: SessionGen,
        output_id: String,
    },
    AskToStart {
        peer: PeerId,
        output: Option<String>,
        reply: oneshot::Sender<Result<Answers, StartOnDeviceError>>,
    },
    /// The capability a request to start was waiting for is open, or can't be opened.
    SendStartRequest {
        request_id: u64,
        capability: Option<u64>,
    },
    /// Stops whatever `peer` is shown. `reply` is set if this PC asked for it.
    StopPeer {
        peer: PeerId,
        generation: Option<SessionGen>,
        reply: Option<oneshot::Sender<bool>>,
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

/// What a device says about a request to start. Closed when it disconnects.
type Answers = mpsc::UnboundedReceiver<screen::ScreenStartReply>;

/// A request to start that a device hasn't settled yet.
struct PendingStart {
    peer: PeerId,
    generation: SessionGen,
    session: anchor_sdk::Session,
    answers: mpsc::UnboundedSender<screen::ScreenStartReply>,
}

/// The captures running for each device, oldest first.
type Captures = Arc<watch::Sender<HashMap<PeerId, Vec<Capture>>>>;

#[derive(Clone, Copy, Debug)]
struct Capture {
    stream: u64,
    sent_a_frame: bool,
}

/// Counts as one of a device's captures until every copy is dropped.
#[derive(Debug)]
struct CaptureGuard {
    peer: PeerId,
    stream: u64,
    sent_a_frame: AtomicBool,
    captures: Captures,
}

impl CaptureGuard {
    fn new(peer: PeerId, stream: u64, captures: Captures) -> Self {
        captures.send_modify(|all| {
            all.entry(peer).or_default().push(Capture {
                stream,
                sent_a_frame: false,
            });
        });
        Self {
            peer,
            stream,
            sent_a_frame: AtomicBool::new(false),
            captures,
        }
    }

    fn sent_frame(&self) {
        if self.sent_a_frame.swap(true, Ordering::Relaxed) {
            return;
        }
        self.captures.send_modify(|all| {
            for capture in all.entry(self.peer).or_default() {
                capture.sent_a_frame |= capture.stream == self.stream;
            }
        });
    }
}

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        self.captures.send_modify(|all| {
            if let Some(captures) = all.get_mut(&self.peer) {
                captures.retain(|c| c.stream != self.stream);
                if captures.is_empty() {
                    all.remove(&self.peer);
                }
            }
        });
    }
}

/// What a device asked its stream to look like. Zero means this PC's setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamQuality {
    pub fps: u32,
    pub bitrate_kbps: u32,
}

/// Numbers a stream's frames.
///
/// Devices drop any frame numbered at or below the last one they showed on the
/// same flow, so the count must carry on when a new stream replaces an old one.
///
/// Hold it for as long as the screen is captured: stopping a stream waits until
/// every copy is dropped.
#[derive(Clone, Debug)]
pub struct FrameNumbers {
    flow: Arc<Mutex<FlowFrames>>,
    stream: u64,
    capture: Arc<CaptureGuard>,
}

#[derive(Debug, Default)]
struct FlowFrames {
    current_stream: u64,
    last_frame: u64,
}

impl FrameNumbers {
    /// The next frame's number, or `None` once a newer stream has taken over.
    pub fn next_frame(&self) -> Option<u64> {
        let mut flow = self.flow.lock().unwrap();
        if flow.current_stream != self.stream {
            return None;
        }
        flow.last_frame += 1;
        self.capture.sent_frame();
        Some(flow.last_frame)
    }
}

/// The datagram flow a device opened for screen frames.
struct ScreenFlow {
    id: u64,
    peer: PeerId,
    frames: Arc<Mutex<FlowFrames>>,
    streams: Arc<IdGen>,
    captures: Captures,
}

impl ScreenFlow {
    fn new(id: u64, peer: PeerId, streams: Arc<IdGen>, captures: Captures) -> Self {
        Self {
            id,
            peer,
            frames: Arc::default(),
            streams,
            captures,
        }
    }

    fn start_stream(&self) -> FrameNumbers {
        let mut flow = self.frames.lock().unwrap();
        flow.current_stream = self.streams.next();
        FrameNumbers {
            flow: self.frames.clone(),
            stream: flow.current_stream,
            capture: Arc::new(CaptureGuard::new(
                self.peer,
                flow.current_stream,
                self.captures.clone(),
            )),
        }
    }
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
        output_name: String,
        session: anchor_sdk::Session,
        cap_session_id: u64,
        flow_id: u64,
        frames: FrameNumbers,
        quality: StreamQuality,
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
    captures: Captures,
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
        let captures = Captures::default();

        // Forward peer disconnect & wire events into the Display actor.
        peers.answer_capability(screen::CAPABILITY_NAME, screen::CAPABILITY_MAJOR);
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
            cmd_tx.downgrade(),
            state_tx,
            stream_tx.clone(),
            captures.clone(),
        ));

        Self {
            cmd_tx,
            state_rx,
            stream_tx,
            captures,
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
        let _ = self.cmd_tx.try_send(Cmd::UpdateMetrics { peer, metrics });
    }

    /// Bind an output (or newly created virtual display) exclusively to `peer`.
    /// Uses `LinkPreference::QuicOnly`. Fails if `org.anchor.screen` can't be opened with the peer.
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

    /// Whether the screen is being captured for `peer`.
    pub fn is_capturing(&self, peer: PeerId) -> bool {
        self.captures.borrow().contains_key(&peer)
    }

    /// Asks a device to open its stream screen and start, as if its user had, and
    /// returns once it shows the picture. Without an `output`, it shows the one it
    /// showed last. Does no harm if it's already streaming.
    ///
    /// Nothing is left streaming after an error, except that with `NeedsTap` the
    /// stream starts when the notification is tapped, and a stream that was already
    /// running isn't stopped.
    pub async fn start_on_device(
        &self,
        peer: PeerId,
        output: Option<&str>,
    ) -> Result<(), StartOnDeviceError> {
        let was_streaming = self.state().streamed_output(peer).is_some();
        let result = self.ask_to_start(peer, output).await;
        let may_still_start = match result {
            // If it streams without having answered, its user started that.
            Err(StartOnDeviceError::NoAnswer) => !self.is_capturing(peer),
            Err(StartOnDeviceError::NoPicture) => true,
            _ => false,
        };
        if may_still_start && !was_streaming {
            let _ = self.stop_peer(peer).await;
        }
        result
    }

    async fn ask_to_start(
        &self,
        peer: PeerId,
        output: Option<&str>,
    ) -> Result<(), StartOnDeviceError> {
        use screen::ScreenStartOutcome as Outcome;
        use tokio::time::{Instant, timeout, timeout_at};

        let (reply, asked) = oneshot::channel();
        let ask = Cmd::AskToStart {
            peer,
            output: output.map(Into::into),
            reply,
        };
        let _ = self.cmd_tx.send(ask).await;
        let mut answers = asked.await.map_err(|_| StartOnDeviceError::NotConnected)??;
        // A device that has just connected may first need to open the capability.
        let mut answer = timeout(START_ANSWER_TIMEOUT * 2, answers.recv())
            .await
            .map_err(|_| StartOnDeviceError::NoAnswer)?;
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            let Some(got) = answer else {
                return Err(StartOnDeviceError::Disconnected);
            };
            match got.outcome() {
                Outcome::Received => {}
                Outcome::Playing => break,
                Outcome::NeedsTap => return Err(StartOnDeviceError::NeedsTap),
                Outcome::Blocked => return Err(StartOnDeviceError::Blocked),
                Outcome::Stopped => return Err(StartOnDeviceError::Stopped),
                Outcome::NoPicture => return Err(StartOnDeviceError::NoPicture),
                Outcome::Failed | Outcome::Unspecified => {
                    return Err(StartOnDeviceError::Failed(if got.detail.is_empty() {
                        "the device couldn't start the stream".into()
                    } else {
                        got.detail
                    }));
                }
            }
            answer = timeout_at(deadline, answers.recv())
                .await
                .map_err(|_| StartOnDeviceError::NoPicture)?;
        }

        // After switching displays, the picture may still be of the one before.
        let mut captures = self.captures.subscribe();
        let sending = captures.wait_for(|all| {
            all.get(&peer)
                .and_then(|captures| captures.last())
                .is_some_and(|newest| newest.sent_a_frame)
        });
        match timeout(FIRST_FRAME_TIMEOUT, sending).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err(StartOnDeviceError::NoPicture),
        }
    }

    /// Stops what `peer` is shown, whichever side started it, and returns once the
    /// screen is no longer captured. Returns whether there was anything to stop.
    /// Also cancels a start that is still under way. Virtual displays are kept.
    pub async fn stop_peer(&self, peer: PeerId) -> Result<bool, DisplayError> {
        let (reply, stopped) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::StopPeer {
                peer,
                generation: None,
                reply: Some(reply),
            })
            .await
            .map_err(|_| DisplayError::Closed)?;
        let was_streaming = stopped.await.map_err(|_| DisplayError::Closed)?;
        let mut captures = self.captures.subscribe();
        let ended = captures.wait_for(|all| !all.contains_key(&peer));
        match tokio::time::timeout(CAPTURE_END_TIMEOUT, ended).await {
            Ok(Ok(_)) => Ok(was_streaming),
            _ => Err(DisplayError::StillCapturing),
        }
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
    cmd_tx: mpsc::WeakSender<Cmd>,
    state_tx: watch::Sender<DisplayState>,
    stream_tx: broadcast::Sender<DisplayStreamEvent>,
    captures: Captures,
) {
    let outbox = Outbox::new(
        peers.clone(),
        LinkPreference::QuicOnly,
        screen::CAPABILITY_NAME,
        screen::CAPABILITY_MAJOR,
    );
    let ids = IdGen::new();
    let streams = Arc::new(IdGen::new());
    let start_requests = IdGen::new();
    let mut pending_starts: HashMap<u64, PendingStart> = HashMap::new();
    // Commands to run before the ones that are waiting.
    let mut first: VecDeque<Cmd> = VecDeque::new();
    let mut sessions: HashMap<DisplaySessionId, DisplaySession> = HashMap::new();
    let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
    let mut flows: HashMap<(PeerId, SessionGen), ScreenFlow> = HashMap::new();
    let mut selected_outputs: HashMap<PeerId, String> = HashMap::new();
    // Kept when a device disconnects, so its next stream looks the same.
    let mut qualities: HashMap<PeerId, StreamQuality> = HashMap::new();

    let publish = |state: &mut DisplayState,
                   sessions: &HashMap<DisplaySessionId, DisplaySession>,
                   tx: &watch::Sender<DisplayState>| {
        let mut list: Vec<_> = sessions.values().cloned().collect();
        list.sort_by_key(|s| s.id.0);
        state.sessions = list;
        let _ = tx.send(state.clone());
    };

    loop {
        let cmd = match first.pop_front() {
            Some(cmd) => cmd,
            None => match cmd_rx.recv().await {
                Some(cmd) => cmd,
                None => break,
            },
        };
        match cmd {
            Cmd::SetOutputs(outputs) => {
                state.outputs = outputs;
                let _ = state_tx.send(state.clone());
            }
            Cmd::UpdateMetrics { peer, metrics } => {
                if let Some(m) = metrics {
                    state.peer_metrics.insert(peer, m.clone());
                    for s in sessions.values_mut() {
                        if s.peer == peer {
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
            Cmd::CreateVirtualOutput {
                width,
                height,
                refresh_mhz,
                scale,
                reply,
            } => match backend.create_virtual_output_scaled(width, height, refresh_mhz, scale) {
                Ok(info) => {
                    state.outputs.push(info.clone());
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
                let Ok(connection) = outbox.connection(peer).await else {
                    let _ = reply.send(Err(DisplayError::PeerNotConnected));
                    continue;
                };
                let session_gen = connection.0;
                let cmd_tx = cmd_tx.clone();
                outbox.queue_on(peer, connection, move |opened| async move {
                    let Ok(channel) = opened else {
                        let _ = reply.send(Err(DisplayError::CapabilityUnavailable));
                        return;
                    };
                    if let Some(cmd_tx) = cmd_tx.upgrade() {
                        let opened = Cmd::StartOpened { peer, session_gen, channel, mode, scale, reply };
                        let _ = cmd_tx.send(opened).await;
                    }
                });
            }
            // Only now is an output made, so that a phone that can't show it leaves none behind.
            Cmd::StartOpened { peer, session_gen, channel, mode, scale, reply } => {
                let Channel { session, id: cid } = channel;
                // It may have disconnected meanwhile.
                if !outbox.connection(peer).await.is_ok_and(|(current, _)| current == session_gen) {
                    let _ = reply.send(Err(DisplayError::PeerNotConnected));
                    continue;
                }
                open_outbound.insert((peer, session_gen), cid);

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
                    } => {
                        // Stopping a stream keeps its display, so use that one again.
                        let kept = state.outputs.iter().find(|o| {
                            o.is_virtual
                                && (o.width, o.height) == (*width, *height)
                                && refresh_mhz.is_none_or(|r| r == o.refresh_mhz)
                                && !sessions.values().any(|s| s.peer != peer && s.output == o.id)
                                && !state
                                    .remote_screen_starts
                                    .iter()
                                    .any(|(p, name)| *p != peer && *name == o.name)
                        });
                        if let Some(kept) = kept {
                            kept.id.clone()
                        } else {
                            match backend
                                .create_virtual_output_scaled(*width, *height, *refresh_mhz, scale)
                            {
                                Ok(info) => {
                                    let id = info.id.clone();
                                    state.outputs.push(info);
                                    id
                                }
                                Err(err) => {
                                    let _ = reply.send(Err(DisplayError::UnknownOutput(err)));
                                    continue;
                                }
                            }
                        }
                    }
                };

                let start_bytes = v2::capabilities::screen::ScreenStart {
                    max_fps: 60,
                    target_bitrate_kbps: 20_000,
                    output_id: output_id.0.clone(),
                }
                .encode_to_vec();
                let _ = session
                    .send_record(cid, screen::START_TYPE_URL, start_bytes)
                    .await;
                if let Some(flow) = flows.get(&(peer, session_gen)) {
                    let _ = stream_tx.send(DisplayStreamEvent::Start {
                        peer,
                        output_name: output_id.0.clone(),
                        session: session.clone(),
                        cap_session_id: cid,
                        flow_id: flow.id,
                        frames: flow.start_stream(),
                        quality: qualities.get(&peer).copied().unwrap_or_default(),
                    });
                }
                // Broadcast updated output list (if virtual output added) + Streaming status
                // so the phone's UI immediately reflects the PC's streaming state.
                send_output_list_to_peer(&session, cid, &state.outputs).await;
                send_screen_status_to_peer(
                    &session,
                    cid,
                    &state.outputs,
                    true,
                    &output_id.0,
                    qualities.get(&peer).copied().unwrap_or_default(),
                )
                .await;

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
                        && !sessions.values().any(|s| s.output == old.output)
                    {
                        let _ = backend.remove_virtual_output(&old.output);
                        state.outputs.retain(|o| o.id != old.output);
                    }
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
                    state.remote_screen_starts.remove(&removed.peer);
                    state.peer_metrics.remove(&removed.peer);
                    if let Some(&cid) = open_outbound.get(&(removed.peer, removed.session_gen))
                        && let Ok(Some((cur_gen, session))) =
                            peers.session_for(removed.peer, LinkPreference::QuicOnly).await
                        && cur_gen == removed.session_gen
                    {
                        let stop_bytes = v2::capabilities::screen::ScreenStop {}.encode_to_vec();
                        let _ = session
                            .send_record(cid, screen::STOP_TYPE_URL, stop_bytes)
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
                            .send_record(cid, screen::STATUS_TYPE_URL, idle_bytes)
                            .await;
                    }
                    let _ = stream_tx.send(DisplayStreamEvent::Stop { peer: removed.peer });
                    publish(&mut state, &sessions, &state_tx);
                    let _ = reply.send(Ok(()));
                } else {
                    let _ = reply.send(Err(DisplayError::UnknownSession(id)));
                }
            }
            Cmd::RemoveVirtualOutput { id, reply } => {
                // Collect every peer actively streaming this output (either via a desktop-created
                // DisplaySession or via a phone-initiated remote_screen_start / selected_output).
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
                for (peer, sel_out) in &selected_outputs {
                    if *sel_out == id.0 && !affected_peers.iter().any(|(p, _)| p == peer) {
                        affected_peers.push((*peer, None));
                    }
                }
                selected_outputs.retain(|_, out| *out != id.0);

                // Stop the screencopy/encoder worker and notify every affected phone BEFORE
                // unplugging the virtual output so neither side keeps streaming a dead output.
                for (peer, maybe_gen) in affected_peers {
                    state.remote_screen_starts.remove(&peer);
                    state.peer_metrics.remove(&peer);
                    let _ = stream_tx.send(DisplayStreamEvent::Stop { peer });
                    if let Ok(Some((cur_gen, session))) =
                        peers.session_for(peer, LinkPreference::QuicOnly).await
                        && maybe_gen.is_none_or(|g| g == cur_gen)
                        && let Some(&cid) = open_outbound.get(&(peer, cur_gen))
                    {
                        let stop_bytes = v2::capabilities::screen::ScreenStop {}.encode_to_vec();
                        let _ = session
                            .send_record(cid, screen::STOP_TYPE_URL, stop_bytes)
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
                            .send_record(cid, screen::STATUS_TYPE_URL, idle_bytes)
                            .await;
                    }
                }

                let _ = backend.remove_virtual_output(&id);
                state.outputs.retain(|o| o.id != id);
                // Refresh output list on every connected screen capability so phones drop the removed output.
                for (&(peer, cur_gen), &cid) in &open_outbound {
                    if let Ok(Some((live_gen, session))) =
                        peers.session_for(peer, LinkPreference::QuicOnly).await
                        && live_gen == cur_gen
                    {
                        let list_bytes = screen::encode_output_list(
                            state
                                .outputs
                                .iter()
                                .map(|o| screen::ScreenOutput {
                                    output_id: o.id.0.clone(),
                                    display_name: o.name.clone(),
                                    width: o.width,
                                    height: o.height,
                                    refresh_millihz: o.refresh_mhz,
                                })
                                .collect(),
                        );
                        let _ = session
                            .send_record(cid, screen::OUTPUT_LIST_TYPE_URL, list_bytes)
                            .await;
                    }
                }
                publish(&mut state, &sessions, &state_tx);
                let _ = reply.send(Ok(()));
            }
            Cmd::SelectOutput {
                peer,
                generation,
                output_id,
            } => {
                let resolved = output_id
                    .parse::<usize>()
                    .ok()
                    .and_then(|idx| state.outputs.get(idx).map(|o| o.name.clone()))
                    .unwrap_or(output_id);
                if !resolved.is_empty() {
                    selected_outputs.insert(peer, resolved.clone());
                    let mut updated_session = false;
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
                        if !sessions.values().any(|s| s.output == old_out) {
                            let _ = backend.remove_virtual_output(&old_out);
                            state.outputs.retain(|o| o.id != old_out);
                        }
                    }
                    if state.remote_screen_starts.contains_key(&peer) {
                        state.remote_screen_starts.insert(peer, resolved.clone());
                        updated_session = true;
                    }
                    if updated_session {
                        publish(&mut state, &sessions, &state_tx);
                    }
                    let is_active = state.remote_screen_starts.contains_key(&peer)
                        || sessions.values().any(|s| {
                            s.peer == peer && s.state == DisplaySessionState::Live
                        });
                    if is_active
                        && let (Some(&cid), Some(flow)) = (
                            open_outbound.get(&(peer, generation)),
                            flows.get(&(peer, generation)),
                        )
                        && let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::QuicOnly).await
                        && cur_gen == generation
                    {
                        let _ = stream_tx.send(DisplayStreamEvent::Start {
                            peer,
                            output_name: resolved.clone(),
                            session: session.clone(),
                            cap_session_id: cid,
                            flow_id: flow.id,
                            frames: flow.start_stream(),
                            quality: qualities.get(&peer).copied().unwrap_or_default(),
                        });
                        send_screen_status_to_peer(
                            &session,
                            cid,
                            &state.outputs,
                            true,
                            &resolved,
                            qualities.get(&peer).copied().unwrap_or_default(),
                        )
                        .await;
                    }
                }
            }
            Cmd::AskToStart {
                peer,
                output,
                reply,
            } => {
                let Ok(Some((generation, session))) =
                    peers.session_for(peer, LinkPreference::QuicOnly).await
                else {
                    let _ = reply.send(Err(StartOnDeviceError::NotConnected));
                    continue;
                };
                if let Some(wanted) = output {
                    let found = state
                        .outputs
                        .iter()
                        .find(|o| o.name.eq_ignore_ascii_case(&wanted) || o.id.0 == wanted);
                    let Some(found) = found else {
                        let _ = reply.send(Err(StartOnDeviceError::UnknownOutput(wanted)));
                        continue;
                    };
                    let streamed = state.streamed_output(peer).map(|o| &o.name);
                    if streamed != Some(&found.name) {
                        first.push_front(Cmd::AskToStart {
                            peer,
                            output: None,
                            reply,
                        });
                        first.push_front(Cmd::SelectOutput {
                            peer,
                            generation,
                            output_id: found.name.clone(),
                        });
                        continue;
                    }
                }
                let request_id = start_requests.next();
                let (answers, received) = mpsc::unbounded_channel();
                pending_starts.retain(|_, start| !start.answers.is_closed());
                pending_starts.insert(
                    request_id,
                    PendingStart {
                        peer,
                        generation,
                        session: session.clone(),
                        answers,
                    },
                );
                let _ = reply.send(Ok(received));
                // Opening it can take seconds, and a stop must get through meanwhile.
                let cmd_tx = cmd_tx.clone();
                tokio::spawn(async move {
                    let capability = session
                        .open_capability(screen::CAPABILITY_NAME, screen::CAPABILITY_MAJOR)
                        .await
                        .ok();
                    if let Some(cmd_tx) = cmd_tx.upgrade() {
                        let send = Cmd::SendStartRequest {
                            request_id,
                            capability,
                        };
                        let _ = cmd_tx.send(send).await;
                    }
                });
            }
            Cmd::SendStartRequest {
                request_id,
                capability,
            } => {
                // Gone if it was stopped or the device disconnected.
                let Some(start) = pending_starts.get(&request_id) else {
                    continue;
                };
                let Some(capability) = capability else {
                    let _ = start.answers.send(screen::ScreenStartReply {
                        outcome: screen::ScreenStartOutcome::Failed as i32,
                        detail: "it can't show streams".into(),
                        ..Default::default()
                    });
                    pending_starts.remove(&request_id);
                    continue;
                };
                let request = screen::encode_start_request(request_id);
                let sent = start
                    .session
                    .send_record(capability, screen::START_REQUEST_TYPE_URL, request)
                    .await;
                if sent.is_err() {
                    pending_starts.remove(&request_id);
                }
            }
            Cmd::StopPeer {
                peer,
                generation,
                reply,
            } => {
                let was_streaming = state.streamed_output(peer).is_some()
                    || state.remote_screen_starts.contains_key(&peer);
                state.remote_screen_starts.remove(&peer);
                if reply.is_some() {
                    pending_starts.retain(|_, start| {
                        let stopped = start.peer == peer;
                        if stopped {
                            let _ = start.answers.send(screen::ScreenStartReply {
                                outcome: screen::ScreenStartOutcome::Stopped as i32,
                                ..Default::default()
                            });
                        }
                        !stopped
                    });
                }
                // Also stop any desktop-initiated sessions targeting this peer.
                let removed_ids: Vec<DisplaySessionId> = sessions
                    .iter()
                    .filter(|(_, s)| s.peer == peer)
                    .map(|(&id, _)| id)
                    .collect();
                for id in removed_ids {
                    if let Some(removed) = sessions.remove(&id)
                        && reply.is_none()
                        && matches!(removed.mode, DisplayMode::Extend { .. })
                    {
                        let _ = backend.remove_virtual_output(&removed.output);
                        state.outputs.retain(|o| o.id != removed.output);
                    }
                }
                state.peer_metrics.remove(&peer);
                publish(&mut state, &sessions, &state_tx);
                let _ = stream_tx.send(DisplayStreamEvent::Stop { peer });
                // Always tell the device, so it goes from "Stopping…" to "Ready".
                if let Ok(Some((cur_gen, session))) =
                    peers.session_for(peer, LinkPreference::QuicOnly).await
                    && generation.is_none_or(|g| g == cur_gen)
                    && let Some(&cid) = open_outbound.get(&(peer, cur_gen))
                {
                    if reply.is_some() {
                        let stop = v2::capabilities::screen::ScreenStop {}.encode_to_vec();
                        let _ = session.send_record(cid, screen::STOP_TYPE_URL, stop).await;
                    }
                    send_screen_status_to_peer(
                        &session,
                        cid,
                        &state.outputs,
                        false,
                        "",
                        StreamQuality::default(),
                    )
                    .await;
                }
                if let Some(reply) = reply {
                    let _ = reply.send(was_streaming);
                }
            }
            Cmd::PeerDisconnected { peer, generation } => {
                pending_starts.retain(|_, start| (start.peer, start.generation) != (peer, generation));
                open_outbound.remove(&(peer, generation));
                flows.remove(&(peer, generation));
                selected_outputs.remove(&peer);
                let mut changed = state.remote_screen_starts.remove(&peer).is_some();
                let _ = stream_tx.send(DisplayStreamEvent::Stop { peer });
                // Only mark sessions belonging to this exact (peer, generation) as Disconnected.
                // Never retarget another peer or disrupt another peer's active display session.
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
                    capability_session_id,
                    capability_name,
                    capability_major,
                    ..
                } if capability_name == screen::CAPABILITY_NAME
                    && capability_major == screen::CAPABILITY_MAJOR =>
                {
                    if let Ok(Some((cur_gen, session))) =
                        peers.session_for(peer, LinkPreference::QuicOnly).await
                        && cur_gen == generation
                    {
                        open_outbound
                            .entry((peer, generation))
                            .or_insert(capability_session_id);
                        // Immediately publish available desktop outputs + current streaming status.
                        send_output_list_to_peer(&session, capability_session_id, &state.outputs)
                            .await;
                        let active_out = sessions
                            .values()
                            .find(|s| s.peer == peer && s.state == DisplaySessionState::Live)
                            .map(|s| s.output.0.as_str())
                            .or_else(|| state.remote_screen_starts.get(&peer).map(|s| s.as_str()));
                        send_screen_status_to_peer(
                            &session,
                            capability_session_id,
                            &state.outputs,
                            active_out.is_some(),
                            active_out.unwrap_or(""),
                            qualities.get(&peer).copied().unwrap_or_default(),
                        )
                        .await;
                    }
                }
                SessionEvent::DatagramFlowOpenRequested {
                    flow_id,
                    payload_type_url,
                    ..
                } if payload_type_url == screen::FRAME_TYPE_URL => {
                    let flow = ScreenFlow::new(flow_id, peer, streams.clone(), captures.clone());
                    let frames = flow.start_stream();
                    flows.insert((peer, generation), flow);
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
                        let _ = stream_tx.send(DisplayStreamEvent::Start {
                            peer,
                            output_name: resolved,
                            session,
                            cap_session_id: cid,
                            flow_id,
                            frames,
                            quality: qualities.get(&peer).copied().unwrap_or_default(),
                        });
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == screen::START_TYPE_URL => {
                    if let Ok(start) = screen::decode_start(&payload) {
                        let resolved = if !start.output_id.is_empty() {
                            start.output_id.clone()
                        } else {
                            selected_outputs
                                .get(&peer)
                                .cloned()
                                .or_else(|| state.outputs.first().map(|o| o.name.clone()))
                                .unwrap_or_default()
                        };
                        let quality = StreamQuality {
                            fps: start.max_fps,
                            bitrate_kbps: start.target_bitrate_kbps,
                        };
                        qualities.insert(peer, quality);
                        state.remote_screen_starts.insert(peer, resolved.clone());
                        let _ = state_tx.send(state.clone());
                        if let (Some(&cid), Some(flow)) = (
                            open_outbound.get(&(peer, generation)),
                            flows.get(&(peer, generation)),
                        ) && let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::QuicOnly).await
                            && cur_gen == generation
                        {
                            let _ = stream_tx.send(DisplayStreamEvent::Start {
                                peer,
                                output_name: resolved.clone(),
                                session: session.clone(),
                                cap_session_id: cid,
                                flow_id: flow.id,
                                frames: flow.start_stream(),
                                quality,
                            });
                            send_screen_status_to_peer(
                                &session,
                                cid,
                                &state.outputs,
                                true,
                                &resolved,
                                quality,
                            )
                            .await;
                        }
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == screen::SELECT_OUTPUT_TYPE_URL => {
                    if let Ok(select) = screen::decode_select_output(&payload) {
                        first.push_back(Cmd::SelectOutput {
                            peer,
                            generation,
                            output_id: select.output_id,
                        });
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
                    first.push_back(Cmd::StopPeer {
                        peer,
                        generation: Some(generation),
                        reply: None,
                    });
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == screen::START_REPLY_TYPE_URL => {
                    if let Ok(answer) = screen::decode_start_reply(&payload)
                        && let Some(start) = pending_starts.get(&answer.request_id)
                        && (start.peer, start.generation) == (peer, generation)
                    {
                        let id = answer.request_id;
                        let settled = answer.outcome() != screen::ScreenStartOutcome::Received;
                        if start.answers.send(answer).is_err() || settled {
                            pending_starts.remove(&id);
                        }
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
    quality: StreamQuality,
) {
    let (idx, width, height) = outputs
        .iter()
        .enumerate()
        .find(|(_, o)| o.name == output_name)
        .map(|(i, o)| (i.to_string(), o.width, o.height))
        .unwrap_or_else(|| ("0".to_string(), 0, 0));
    let payload = screen::encode_status(screen::ScreenStatus {
        state: if streaming {
            v2::capabilities::screen::ScreenState::Streaming as i32
        } else {
            v2::capabilities::screen::ScreenState::Stopped as i32
        },
        output_id: idx,
        width: if streaming { width } else { 0 },
        height: if streaming { height } else { 0 },
        fps: if streaming { quality.fps } else { 0 },
        bitrate_kbps: if streaming { quality.bitrate_kbps } else { 0 },
    });
    let _ = session
        .send_record(cap_session_id, screen::STATUS_TYPE_URL, payload)
        .await;
}
