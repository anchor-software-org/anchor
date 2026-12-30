//! Layer 3 composition root: `AnchorCore`.
//!
//! Every handle on `AnchorCore` is a cheap-to-clone actor/watch handle with
//! zero `Arc<Mutex<_>>` exposed to UI or CLI callers.

pub mod bluetooth;
pub mod capabilities;
pub mod clipboard;
pub mod display;
pub mod community;
pub mod extensions;
pub mod http;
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
    UUID_A2DP_SINK, UUID_A2DP_SOURCE, UUID_HFP_AG, UUID_HFP_HF, format_mac, load_peer_bindings,
    parse_mac, save_peer_bindings,
};
pub use capabilities::{
    BoxFuture, CapabilityContext, CapabilityProvider, CapabilityRegistry, RegistryError,
    open_peer_capability,
};
pub use clipboard::{ClipboardError, ClipboardHandle, ClipboardItem, ClipboardState};
pub use display::{
    CaptureMetrics, DisplayError, DisplayHandle, DisplayMode, DisplaySession, DisplaySessionState,
    DisplayState, DisplayStreamEvent, FrameNumbers, OutputBackend, OutputInfo, PeerDisplayInfo, StreamQuality,
    VirtualOutputBackend,
};
pub use community::{
    CommunityExtension, CommunityHandle, CommunityPackage, CommunitySource, CommunityState,
    FOLDER as COMMUNITY_FOLDER,
};
pub use extensions::{
    ExtensionManifest, ExtensionRecord, ExtensionsHandle, ExtensionsState, validate_manifest,
};
pub use files::{FileError, FilesHandle, FilesState, TransferDirection, TransferRecord};
pub use input::{InputHandle, InputState, RemoteInputEvent};
pub use services::{
    AudioCodecChoice, AudioHandle, AudioState, CameraHandle, CameraState, CapabilityStatus, CliAccess,
    CommandError, CommandsHandle, CommandsState, DesktopSettings, EnvironmentCapabilities,
    LinkPriorityPolicy, MediaHandle, MediaState, MediaTarget, MediaTrack, NotificationItem,
    NotificationsHandle, PendingSms, RemoteCommandRun, RemoteThemeCatalog, RunningCommand,
    SavedCommand, SessionKind, SmsAttachmentPreview, SmsChatMessage, SmsError, SmsHandle, SmsState,
    SmsThreadMessages, SmsThreadSummary, SyncedThemeEntry, SystemHandle, SystemState, ThemesHandle,
    ThemesState, WindowControlsMode, no_setting,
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
    pub audio: AudioHandle,
    pub notifications: NotificationsHandle,
    pub sms: SmsHandle,
    pub media: MediaHandle,
    pub commands: CommandsHandle,
    pub themes: ThemesHandle,
    pub bluetooth: BluetoothHandle,
    pub extensions: ExtensionsHandle,
    pub community: CommunityHandle,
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
        Self::start_with_providers(config, bluetooth_backend, CapabilityRegistry::new())
    }

    /// Start `AnchorCore` with custom [`CapabilityProvider`]s registered in
    /// `providers`. Each provider's capability advertisement is automatically
    /// merged into the node's primary endpoint advertisement before the QUIC
    /// endpoint begins accepting peers.
    pub fn start_with_providers(
        mut config: CoreConfig,
        bluetooth_backend: Arc<dyn BluetoothBackend>,
        providers: CapabilityRegistry,
    ) -> Result<Self, EndpointError> {
        if !providers.is_empty() {
            if config.endpoint.session_identity.endpoints.is_empty() {
                config
                    .endpoint
                    .session_identity
                    .endpoints
                    .push(anchor_sdk::v2::EndpointAdvertisement {
                        endpoint_id: "io.anchor.node".into(),
                        capabilities: Vec::new(),
                    });
            }
            providers.merge_into_endpoint(&mut config.endpoint.session_identity.endpoints[0]);
        }
        let peers = PeersHandle::start(config.endpoint)?;
        Ok(Self::from_peers_with_providers(
            peers,
            config.shared_folder,
            config.environment,
            config.output_backend,
            bluetooth_backend,
            providers,
        ))
    }

    /// Start `AnchorCore` with local out-of-process extension supervision enabled
    /// under `extensions_dir`. Other constructors leave local extension execution
    /// disabled so headless embedders and tests never spawn user binaries.
    pub fn start_with_extensions(
        config: CoreConfig,
        bluetooth_backend: Arc<dyn BluetoothBackend>,
        providers: CapabilityRegistry,
        extensions_dir: PathBuf,
        enabled_extensions_path: PathBuf,
    ) -> Result<Self, EndpointError> {
        let mut config = config;
        if !providers.is_empty() {
            if config.endpoint.session_identity.endpoints.is_empty() {
                config
                    .endpoint
                    .session_identity
                    .endpoints
                    .push(anchor_sdk::v2::EndpointAdvertisement {
                        endpoint_id: "io.anchor.node".into(),
                        capabilities: Vec::new(),
                    });
            }
            providers.merge_into_endpoint(&mut config.endpoint.session_identity.endpoints[0]);
        }
        let peers = PeersHandle::start(config.endpoint)?;
        Ok(Self::from_peers_with_extensions(
            peers,
            config.shared_folder,
            config.environment,
            config.output_backend,
            bluetooth_backend,
            providers,
            extensions_dir,
            enabled_extensions_path,
        ))
    }

    pub fn from_peers(
        peers: PeersHandle,
        shared_folder: PathBuf,
        environment: EnvironmentCapabilities,
        output_backend: Box<dyn OutputBackend>,
    ) -> Self {
        Self::from_peers_with_providers(
            peers,
            shared_folder,
            environment,
            output_backend,
            Arc::new(NoopBluetoothBackend),
            CapabilityRegistry::new(),
        )
    }

    pub fn from_peers_with_bluetooth(
        peers: PeersHandle,
        shared_folder: PathBuf,
        environment: EnvironmentCapabilities,
        output_backend: Box<dyn OutputBackend>,
        bluetooth_backend: Arc<dyn BluetoothBackend>,
    ) -> Self {
        Self::from_peers_with_providers(
            peers,
            shared_folder,
            environment,
            output_backend,
            bluetooth_backend,
            CapabilityRegistry::new(),
        )
    }

    pub fn from_peers_with_providers(
        peers: PeersHandle,
        shared_folder: PathBuf,
        environment: EnvironmentCapabilities,
        output_backend: Box<dyn OutputBackend>,
        bluetooth_backend: Arc<dyn BluetoothBackend>,
        providers: CapabilityRegistry,
    ) -> Self {
        Self::build_core(
            peers,
            shared_folder,
            environment,
            output_backend,
            bluetooth_backend,
            providers,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_peers_with_extensions(
        peers: PeersHandle,
        shared_folder: PathBuf,
        environment: EnvironmentCapabilities,
        output_backend: Box<dyn OutputBackend>,
        bluetooth_backend: Arc<dyn BluetoothBackend>,
        providers: CapabilityRegistry,
        extensions_dir: PathBuf,
        enabled_extensions_path: PathBuf,
    ) -> Self {
        Self::build_core(
            peers,
            shared_folder,
            environment,
            output_backend,
            bluetooth_backend,
            providers,
            Some((extensions_dir, enabled_extensions_path)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_core(
        peers: PeersHandle,
        shared_folder: PathBuf,
        environment: EnvironmentCapabilities,
        output_backend: Box<dyn OutputBackend>,
        bluetooth_backend: Arc<dyn BluetoothBackend>,
        providers: CapabilityRegistry,
        extensions_paths: Option<(PathBuf, PathBuf)>,
    ) -> Self {
        let display = DisplayHandle::spawn(peers.clone(), output_backend);
        let input = InputHandle::spawn(peers.clone());
        let clipboard = ClipboardHandle::spawn(peers.clone());
        let system = SystemHandle::new(environment);
        let files = FilesHandle::spawn_with_clipboard(
            peers.clone(),
            shared_folder,
            system.clone(),
            Some(clipboard.clone()),
        );
        let camera = CameraHandle::new();
        let audio = AudioHandle::new();
        let notifications = NotificationsHandle::spawn(peers.clone());
        let sms = SmsHandle::spawn(peers.clone());
        let media = MediaHandle::spawn(peers.clone());
        let commands = CommandsHandle::spawn(peers.clone());
        let themes = ThemesHandle::spawn(peers.clone());
        let bluetooth = BluetoothHandle::start(peers.clone(), bluetooth_backend);
        let (extensions, community) = match extensions_paths {
            Some((dir, enabled_path)) => {
                let extensions = ExtensionsHandle::spawn(
                    peers.clone(),
                    system.clone(),
                    dir.clone(),
                    enabled_path,
                );
                let community = CommunityHandle::spawn(
                    system.clone(),
                    extensions.clone(),
                    dir,
                    CommunitySource::default(),
                );
                (extensions, community)
            }
            None => (
                ExtensionsHandle::disabled(),
                CommunityHandle::disabled(system.clone()),
            ),
        };
        providers.spawn(peers.clone(), system.clone());

        // Stream peer lifecycle events straight into `system.logs` so the Logs
        // page always reflects live AnchorCore activity, and approve
        // `org.anchor.camera@1` capability opens (`org.anchor.device@1` is
        // accepted by `ThemesHandle`).
        let mut log_events = peers.subscribe();
        let log_system = system.clone();
        let cap_peers = peers.clone();
        tokio::spawn(async move {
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
                    }
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        log_system.push_log(format!(
                            "peer {:02x}{:02x}… disconnected (gen={})",
                            peer.0[0], peer.0[1], generation.0
                        ));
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
                        log_system.push_log(format!(
                            "peer {:02x}{:02x}… opened {capability_name}@{capability_major} (session={capability_session_id})",
                            peer.0[0], peer.0[1]
                        ));
                        let is_cam = capability_name == anchor_sdk::camera::CAPABILITY_NAME
                            && capability_major == anchor_sdk::camera::CAPABILITY_MAJOR;
                        let is_audio = capability_name == anchor_sdk::audio::CAPABILITY_NAME
                            && capability_major == anchor_sdk::audio::CAPABILITY_MAJOR;
                        if (is_cam || is_audio)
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
                                type_url, payload, ..
                            },
                        ..
                    }) => {
                        let short_type = type_url.rsplit('.').next().unwrap_or(&type_url);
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
                                flow_id,
                                payload_type_url,
                                ..
                            },
                    }) => {
                        let short = payload_type_url.rsplit('.').next().unwrap_or(&payload_type_url);
                        log_system.push_log(format!(
                            "peer {:02x}{:02x}… opened datagram flow={flow_id} ({short})",
                            peer.0[0], peer.0[1]
                        ));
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
            audio,
            notifications,
            sms,
            media,
            commands,
            themes,
            bluetooth,
            extensions,
            community,
            system,
        }
    }

    pub async fn shutdown(&self) {
        self.peers.shutdown().await;
    }
}
