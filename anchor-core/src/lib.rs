//! Layer 3 composition root: `AnchorCore`.
//!
//! Every handle on `AnchorCore` is a cheap-to-clone actor/watch handle with
//! zero `Arc<Mutex<_>>` exposed to UI or CLI callers.

pub mod bluetooth;
pub mod clipboard;
pub mod display;
pub mod files;
pub mod input;
pub mod services;
pub mod trust_store;
pub mod types;
pub(crate) mod wire;

use std::path::PathBuf;
use std::sync::Arc;

use anchor_sdk::{EndpointConfig, EndpointError, PeerEvent, PeersHandle};

pub use bluetooth::{
    ActiveCallInfo, BluetoothAdapterStatus, BluetoothBackend, BluetoothDeviceInfo, BluetoothHandle,
    BluetoothState, CallAudioProbe, CallAudioState, CallPhase, NoopBluetoothBackend,
    UUID_A2DP_SINK, UUID_A2DP_SOURCE, UUID_HFP_AG, UUID_HFP_HF, format_mac, parse_mac,
};
pub use clipboard::{ClipboardError, ClipboardHandle, ClipboardItem, ClipboardState};
pub use display::{
    CaptureMetrics, DisplayError, DisplayHandle, DisplayMode, DisplaySession, DisplaySessionState,
    DisplayState, DisplayStreamEvent, OutputBackend, OutputInfo, PeerDisplayInfo,
    VirtualOutputBackend,
};
pub use files::{FileError, FilesHandle, FilesState, TransferDirection, TransferRecord};
pub use input::{InputHandle, InputState, RemoteInputEvent};
pub use services::{
    CameraHandle, CameraState, CommandError, CommandsHandle, CommandsState, DesktopSettings,
    EnvironmentCapabilities, LinkPriorityPolicy, MediaHandle, MediaState, MediaTarget, MediaTrack,
    NotificationItem, NotificationsHandle, PendingSms, RemoteCommandRun, RemoteThemeCatalog,
    SavedCommand, SmsAttachmentPreview, SmsChatMessage, SmsError, SmsHandle, SmsState,
    SmsThreadMessages, SmsThreadSummary, SyncedThemeEntry, SystemHandle, SystemState, ThemesHandle,
    ThemesState, WireDirection, WireTraceEntry,
};
pub use types::{DisplaySessionId, OperationId, OperationState, OutputId};

/// Single composition root for Anchor's desktop/headless core.
/// Clone freely across GPUI views, background tasks, or CLI commands.
#[derive(Clone)]
pub struct AnchorCore {
    pub peers: PeersHandle,
    pub display: DisplayHandle,
    pub input: InputHandle,
    pub clipboard: ClipboardHandle,
    pub files: FilesHandle,
    pub camera: CameraHandle,
    pub notifications: NotificationsHandle,
    pub sms: SmsHandle,
    pub media: MediaHandle,
    pub commands: CommandsHandle,
    pub themes: ThemesHandle,
    pub bluetooth: BluetoothHandle,
    pub system: SystemHandle,
}

pub struct CoreConfig {
    pub endpoint: EndpointConfig,
    pub shared_folder: PathBuf,
    pub environment: EnvironmentCapabilities,
    pub output_backend: Box<dyn OutputBackend>,
}

impl AnchorCore {
    pub fn start(config: CoreConfig) -> Result<Self, EndpointError> {
        Self::start_with_bluetooth(config, Arc::new(NoopBluetoothBackend))
    }

    pub fn start_with_bluetooth(
        config: CoreConfig,
        bluetooth_backend: Arc<dyn BluetoothBackend>,
    ) -> Result<Self, EndpointError> {
        let peers = PeersHandle::start(config.endpoint)?;
        Ok(Self::from_peers_with_bluetooth(
            peers,
            config.shared_folder,
            config.environment,
            config.output_backend,
            bluetooth_backend,
        ))
    }

    pub fn from_peers(
        peers: PeersHandle,
        shared_folder: PathBuf,
        environment: EnvironmentCapabilities,
        output_backend: Box<dyn OutputBackend>,
    ) -> Self {
        Self::from_peers_with_bluetooth(
            peers,
            shared_folder,
            environment,
            output_backend,
            Arc::new(NoopBluetoothBackend),
        )
    }

    pub fn from_peers_with_bluetooth(
        peers: PeersHandle,
        shared_folder: PathBuf,
        environment: EnvironmentCapabilities,
        output_backend: Box<dyn OutputBackend>,
        bluetooth_backend: Arc<dyn BluetoothBackend>,
    ) -> Self {
        let display = DisplayHandle::spawn(peers.clone(), output_backend);
        let input = InputHandle::spawn(peers.clone());
        let clipboard = ClipboardHandle::spawn(peers.clone());
        let files = FilesHandle::spawn(peers.clone(), shared_folder);
        let camera = CameraHandle::new();
        let notifications = NotificationsHandle::spawn(peers.clone());
        let sms = SmsHandle::spawn(peers.clone());
        let media = MediaHandle::spawn(peers.clone());
        let commands = CommandsHandle::spawn(peers.clone());
        let themes = ThemesHandle::spawn(peers.clone());
        let bluetooth = BluetoothHandle::start(peers.clone(), bluetooth_backend);
        let system = SystemHandle::new(environment);

        // Stream peer lifecycle events straight into `system.logs` so the Logs
        // page always reflects live AnchorCore activity, and approve
        // `org.anchor.camera@1` capability opens (`org.anchor.device@1` is
        // accepted by `ThemesHandle`).
        let mut log_events = peers.subscribe();
        let log_system = system.clone();
        let cap_peers = peers.clone();
        tokio::spawn(async move {
            let mut cap_names: std::collections::HashMap<(anchor_sdk::PeerId, u64), String> =
                std::collections::HashMap::new();
            loop {
                match log_events.recv().await {
                    Ok(PeerEvent::Connected {
                        peer,
                        generation,
                        link,
                    }) => {
                        log_system.push_log(format!(
                            "peer {:02x}{:02x}… connected ({link:?}, gen={})",
                            peer.0[0], peer.0[1], generation.0
                        ));
                        log_system.push_wire_trace(
                            peer,
                            WireDirection::In,
                            "session",
                            "session",
                            "Connected",
                            0,
                            format!("{link:?} gen={}", generation.0),
                        );
                    }
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        cap_names.retain(|(p, _), _| *p != peer);
                        log_system.push_log(format!(
                            "peer {:02x}{:02x}… disconnected (gen={})",
                            peer.0[0], peer.0[1], generation.0
                        ));
                        log_system.push_wire_trace(
                            peer,
                            WireDirection::In,
                            "session",
                            "session",
                            "Disconnected",
                            0,
                            format!("gen={}", generation.0),
                        );
                    }
                    Ok(PeerEvent::Revoked { peer }) => {
                        log_system.push_log(format!("peer {:02x}{:02x}… unpaired", peer.0[0], peer.0[1]));
                    }
                    Ok(PeerEvent::PairingRequested(req)) => {
                        log_system.push_log(format!("pairing request from {}", req.display_name));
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
                    }) => {
                        cap_names.insert((peer, capability_session_id), capability_name.clone());
                        log_system.push_log(format!(
                            "peer {:02x}{:02x}… opened {capability_name}@{capability_major} (session={capability_session_id})",
                            peer.0[0], peer.0[1]
                        ));
                        log_system.push_wire_trace(
                            peer,
                            WireDirection::In,
                            "control",
                            capability_name.clone(),
                            "CapabilityOpen",
                            0,
                            format!("session={capability_session_id} @{capability_major}"),
                        );
                        let is_cam = capability_name == anchor_sdk::camera::CAPABILITY_NAME
                            && capability_major == anchor_sdk::camera::CAPABILITY_MAJOR;
                        if is_cam
                            && let Ok(Some((cur_gen, session))) = cap_peers
                                .session_for(peer, anchor_sdk::LinkPreference::Fastest)
                                .await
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
                                capability_session_id,
                                type_url,
                                payload,
                            },
                        ..
                    }) => {
                        let short_type = type_url.rsplit('.').next().unwrap_or(&type_url);
                        let cap_label = cap_names
                            .get(&(peer, capability_session_id))
                            .cloned()
                            .unwrap_or_else(|| format!("cap#{capability_session_id}"));
                        // Skip noisy high-rate pointer motion records from the packet viewer.
                        if short_type != "InputPointerRelative"
                            && short_type != "InputPointerAbsolute"
                        {
                            log_system.push_wire_trace(
                                peer,
                                WireDirection::In,
                                "control",
                                cap_label,
                                short_type,
                                payload.len(),
                                format!("session={capability_session_id}"),
                            );
                        }
                        log_system.push_log(format!(
                            "peer {:02x}{:02x}… record {short_type} ({} B)",
                            peer.0[0],
                            peer.0[1],
                            payload.len()
                        ));
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event:
                            anchor_sdk::SessionEvent::DatagramFlowOpenRequested {
                                request_id,
                                capability_session_id,
                                flow_id,
                                payload_type_url,
                                ..
                            },
                    }) => {
                        let short = payload_type_url.rsplit('.').next().unwrap_or(&payload_type_url);
                        let cap_label = cap_names
                            .get(&(peer, capability_session_id))
                            .cloned()
                            .unwrap_or_else(|| format!("cap#{capability_session_id}"));
                        log_system.push_log(format!(
                            "peer {:02x}{:02x}… opened datagram flow={flow_id} ({short})",
                            peer.0[0], peer.0[1]
                        ));
                        log_system.push_wire_trace(
                            peer,
                            WireDirection::In,
                            "datagram",
                            cap_label,
                            "DatagramFlowOpen",
                            0,
                            format!("flow={flow_id} {short} (per-frame video hidden)"),
                        );
                        if let Ok(Some((cur_gen, session))) = cap_peers
                            .session_for(peer, anchor_sdk::LinkPreference::Fastest)
                            .await
                            && cur_gen == generation
                        {
                            let _ = session.accept_datagram_flow_open(request_id, flow_id).await;
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event: anchor_sdk::SessionEvent::Ping { request_id, nonce },
                    }) => {
                        if let Ok(Some((cur_gen, session))) = cap_peers
                            .session_for(peer, anchor_sdk::LinkPreference::Fastest)
                            .await
                            && cur_gen == generation
                        {
                            let _ = session.pong(request_id, nonce).await;
                            log_system.push_wire_trace(
                                peer,
                                WireDirection::Out,
                                "control",
                                "session",
                                "Pong",
                                8,
                                format!("nonce={nonce}"),
                            );
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        Self {
            peers,
            display,
            input,
            clipboard,
            files,
            camera,
            notifications,
            sms,
            media,
            commands,
            themes,
            bluetooth,
            system,
        }
    }

    pub async fn shutdown(&self) {
        self.peers.shutdown().await;
    }
}
