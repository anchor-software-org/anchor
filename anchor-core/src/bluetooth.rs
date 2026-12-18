//! Actor-backed Bluetooth link + HFP/A2DP Call Audio service.
//!
//! Coordinates three layers without exposing any `Arc<Mutex<_>>` to callers:
//! 1. **Adapter & Device discovery** via a pluggable `BluetoothBackend`
//!    (BlueZ D-Bus + PipeWire on Linux, or an in-memory mock backend in tests/VMs).
//! 2. **Multi-link `PeerManager` sync** — binds paired BlueZ devices to trusted
//!    Anchor `PeerId`s (auto-matched by name or explicitly bound) and drives
//!    `PeersHandle::set_bluetooth_link` so `LinkKind::Bluetooth` appears alongside
//!    Wi-Fi / USB without disturbing QUIC sessions.
//! 3. **Call Audio (HFP-HF / A2DP Sink)** — tracks active call state, audio
//!    routing (`PC` vs `Phone`), microphone mute, and call volume (`0.0..=1.0`).

use std::collections::HashMap;
use std::sync::Arc;

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent, SessionGen, calls};
use tokio::sync::{mpsc, oneshot, watch};

/// Standard Bluetooth Hands-Free Profile UUIDs (HFP-HF & HFP-AG).
pub const UUID_HFP_HF: &str = "0000111e-0000-1000-8000-00805f9b34fb";
pub const UUID_HFP_AG: &str = "0000111f-0000-1000-8000-00805f9b34fb";
/// Standard Bluetooth A2DP Audio Source / Sink UUIDs.
pub const UUID_A2DP_SOURCE: &str = "0000110a-0000-1000-8000-00805f9b34fb";
pub const UUID_A2DP_SINK: &str = "0000110b-0000-1000-8000-00805f9b34fb";

pub fn format_mac(mac: [u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() != 6 {
        return None;
    }
    let mut out = [0u8; 6];
    for (i, part) in parts.iter().enumerate() {
        out[i] = u8::from_str_radix(part, 16).ok()?;
    }
    Some(out)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BluetoothAdapterStatus {
    pub available: bool,
    pub powered: bool,
    pub soft_blocked: bool,
    pub address: Option<[u8; 6]>,
    pub name: String,
    pub discovering: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothDeviceInfo {
    pub address: [u8; 6],
    pub object_path: String,
    pub name: String,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
    pub uuids: Vec<String>,
}

impl BluetoothDeviceInfo {
    pub fn mac_string(&self) -> String {
        format_mac(self.address)
    }

    pub fn supports_hfp(&self) -> bool {
        self.uuids.iter().any(|u| {
            let l = u.to_ascii_lowercase();
            l == UUID_HFP_HF || l == UUID_HFP_AG || l.starts_with("0000111e") || l.starts_with("0000111f")
        })
    }

    pub fn supports_a2dp(&self) -> bool {
        self.uuids.iter().any(|u| {
            let l = u.to_ascii_lowercase();
            l == UUID_A2DP_SOURCE || l == UUID_A2DP_SINK || l.starts_with("0000110a") || l.starts_with("0000110b")
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallPhase {
    Ringing,
    Active,
    Held,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveCallInfo {
    pub call_id: String,
    pub peer: PeerId,
    pub caller_name: String,
    pub caller_number: String,
    pub phase: CallPhase,
    pub muted: bool,
    pub audio_on_pc: bool,
    pub started_at_unix_ms: u64,
    pub can_answer: bool,
    pub can_hangup: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallAudioProbe {
    pub hfp_active: bool,
    pub a2dp_active: bool,
    pub mic_muted: bool,
    pub call_volume: f32,
    pub active_device_mac: Option<[u8; 6]>,
}

impl Default for CallAudioProbe {
    fn default() -> Self {
        Self {
            hfp_active: false,
            a2dp_active: false,
            mic_muted: false,
            call_volume: 1.0,
            active_device_mac: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallAudioState {
    pub hfp_active: bool,
    pub a2dp_active: bool,
    pub mic_muted: bool,
    pub call_volume: f32,
    pub active_device_mac: Option<[u8; 6]>,
    pub active_call: Option<ActiveCallInfo>,
}

impl Default for CallAudioState {
    fn default() -> Self {
        Self {
            hfp_active: false,
            a2dp_active: false,
            mic_muted: false,
            call_volume: 1.0,
            active_device_mac: None,
            active_call: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BluetoothState {
    pub adapter: BluetoothAdapterStatus,
    pub devices: Vec<BluetoothDeviceInfo>,
    /// Maps an Anchor `PeerId` to its paired Bluetooth MAC address.
    pub peer_bindings: HashMap<PeerId, [u8; 6]>,
    /// Peer currently undergoing 1-click Bluetooth pairing, if any.
    pub pairing_peer: Option<PeerId>,
    /// Whether newly connected Bluetooth phones auto-route call/media audio to PC.
    /// Defaults to `false` so connecting Bluetooth never hijacks phone audio unexpectedly.
    pub auto_route_audio: bool,
    pub call_audio: CallAudioState,
    pub last_error: Option<String>,
}

impl BluetoothState {
    /// Look up the Bluetooth device currently bound to `peer`, if any.
    pub fn device_for_peer(&self, peer: PeerId) -> Option<&BluetoothDeviceInfo> {
        let mac = self.peer_bindings.get(&peer)?;
        self.devices.iter().find(|d| d.address == *mac)
    }
}

/// Pluggable platform backend for BlueZ + PipeWire HFP/A2DP operations.
///
/// All methods are executed on Tokio's blocking pool inside `BluetoothHandle`'s
/// actor so D-Bus/PipeWire IPC never stalls async tasks.
pub trait BluetoothBackend: Send + Sync + 'static {
    fn probe_adapter(&self) -> BluetoothAdapterStatus;
    fn set_powered(&self, powered: bool) -> Result<(), String>;
    fn list_devices(&self) -> Result<Vec<BluetoothDeviceInfo>, String>;
    fn connect_device(&self, mac: [u8; 6]) -> Result<(), String>;
    fn disconnect_device(&self, mac: [u8; 6]) -> Result<(), String>;
    fn probe_call_audio(&self, mac: Option<[u8; 6]>) -> CallAudioProbe;
    fn set_call_audio_route(&self, mac: [u8; 6], route_to_pc: bool) -> Result<(), String>;
    fn set_mic_muted(&self, muted: bool) -> Result<(), String>;
    fn set_call_volume(&self, volume: f32) -> Result<(), String>;
    /// Power on adapter, enable discoverable/pairable for `timeout_secs`, and
    /// register an auto-accept BlueZ Agent1. Returns `(adapter_mac, adapter_name)`.
    fn begin_pairing(&self, _timeout_secs: u32) -> Result<([u8; 6], String), String> {
        Err("Bluetooth pairing not supported by this backend".into())
    }
    /// Turn off discoverable/pairable mode and unregister any temporary pairing agent.
    fn finish_pairing(&self) -> Result<(), String> {
        Ok(())
    }
    /// Remove a stale/broken bond from the local adapter.
    fn remove_device(&self, _mac: [u8; 6]) -> Result<(), String> {
        Ok(())
    }
}

/// Default no-op backend for headless tests or systems without Bluetooth.
#[derive(Default)]
pub struct NoopBluetoothBackend;

impl BluetoothBackend for NoopBluetoothBackend {
    fn probe_adapter(&self) -> BluetoothAdapterStatus {
        BluetoothAdapterStatus::default()
    }
    fn set_powered(&self, _powered: bool) -> Result<(), String> {
        Err("no Bluetooth adapter available".into())
    }
    fn list_devices(&self) -> Result<Vec<BluetoothDeviceInfo>, String> {
        Ok(Vec::new())
    }
    fn connect_device(&self, _mac: [u8; 6]) -> Result<(), String> {
        Err("no Bluetooth adapter available".into())
    }
    fn disconnect_device(&self, _mac: [u8; 6]) -> Result<(), String> {
        Ok(())
    }
    fn probe_call_audio(&self, _mac: Option<[u8; 6]>) -> CallAudioProbe {
        CallAudioProbe::default()
    }
    fn set_call_audio_route(&self, _mac: [u8; 6], _route_to_pc: bool) -> Result<(), String> {
        Err("no Bluetooth adapter available".into())
    }
    fn set_mic_muted(&self, _muted: bool) -> Result<(), String> {
        Ok(())
    }
    fn set_call_volume(&self, _volume: f32) -> Result<(), String> {
        Ok(())
    }
}

enum BtCmd {
    Refresh(oneshot::Sender<()>),
    SetPowered(bool, oneshot::Sender<Result<(), String>>),
    BindPeer(PeerId, [u8; 6], oneshot::Sender<()>),
    ConnectDevice([u8; 6], oneshot::Sender<Result<(), String>>),
    DisconnectDevice([u8; 6], oneshot::Sender<Result<(), String>>),
    ConnectPeer(PeerId, oneshot::Sender<Result<(), String>>),
    DisconnectPeer(PeerId, oneshot::Sender<Result<(), String>>),
    SetCallAudioRoute(PeerId, bool, oneshot::Sender<Result<(), String>>),
    SetMicMuted(bool, oneshot::Sender<Result<(), String>>),
    SetCallVolume(f32, oneshot::Sender<Result<(), String>>),
    SetActiveCall(Option<ActiveCallInfo>, oneshot::Sender<()>),
    SendCallCommand {
        peer: PeerId,
        call_id: String,
        action: calls::CallCommandAction,
        muted: bool,
        audio_on_pc: bool,
        phone_number: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    StartPairing {
        peer: PeerId,
        timeout_secs: u32,
        reply: oneshot::Sender<Result<(), String>>,
    },
    CancelPairing(oneshot::Sender<()>),
    SetAutoRouteAudio(bool, oneshot::Sender<()>),
    ClearError,
}

/// Cheap-to-clone actor handle for Bluetooth links and HFP/A2DP call audio.
#[derive(Clone)]
pub struct BluetoothHandle {
    cmd_tx: mpsc::Sender<BtCmd>,
    state_rx: watch::Receiver<BluetoothState>,
}

impl BluetoothHandle {
    pub fn start(peers: PeersHandle, backend: Arc<dyn BluetoothBackend>) -> Self {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<BtCmd>(64);
        let (state_tx, state_rx) = watch::channel(BluetoothState::default());

        tokio::spawn(async move {
            let mut state = BluetoothState::default();

            // Helper closure to refresh adapter, devices, peer bindings, PeerManager slots, and call audio.
            async fn do_refresh(
                state: &mut BluetoothState,
                peers: &PeersHandle,
                backend: &Arc<dyn BluetoothBackend>,
                state_tx: &watch::Sender<BluetoothState>,
            ) {
                let b = backend.clone();
                let (adapter, devices_res) = tokio::task::spawn_blocking(move || {
                    let adapter = b.probe_adapter();
                    let devices = b.list_devices();
                    (adapter, devices)
                })
                .await
                .unwrap_or_else(|e| (BluetoothAdapterStatus::default(), Err(e.to_string())));

                state.adapter = adapter;
                match devices_res {
                    Ok(mut devs) => {
                        devs.sort_by(|a, b| {
                            b.connected
                                .cmp(&a.connected)
                                .then(b.paired.cmp(&a.paired))
                                .then(a.name.cmp(&b.name))
                        });
                        state.devices = devs;
                    }
                    Err(e) => {
                        state.last_error = Some(e);
                    }
                }

                // Auto-match paired BlueZ devices to trusted Anchor peers by normalized display name
                // if that peer does not already have an explicit binding.
                let snapshots = peers.watch().borrow().clone();
                for snap in &snapshots {
                    if snap.trust != anchor_sdk::TrustState::Trusted {
                        continue;
                    }
                    if state.peer_bindings.contains_key(&snap.id) {
                        continue;
                    }
                    let target = snap.display_name.trim().to_ascii_lowercase();
                    if target.is_empty() {
                        continue;
                    }
                    if let Some(dev) = state.devices.iter().find(|d| {
                        d.paired && d.name.trim().to_ascii_lowercase() == target
                    }) {
                        state.peer_bindings.insert(snap.id, dev.address);
                    }
                }

                // Sync every bound peer's live Bluetooth connection into PeerManager's TransportSlot::Bluetooth.
                let mut connected_mac = None;
                for (&peer_id, &mac) in &state.peer_bindings {
                    let is_conn = state
                        .adapter
                        .powered
                        && state
                            .devices
                            .iter()
                            .any(|d| d.address == mac && d.connected);
                    if is_conn && connected_mac.is_none() {
                        connected_mac = Some(mac);
                    }
                    let _ = peers.set_bluetooth_link(peer_id, mac, is_conn).await;
                }

                // Probe PipeWire HFP/A2DP call audio state for the active/connected device.
                let active_mac = state
                    .call_audio
                    .active_call
                    .as_ref()
                    .and_then(|c| state.peer_bindings.get(&c.peer).copied())
                    .or(connected_mac);
                let b2 = backend.clone();
                let probe = tokio::task::spawn_blocking(move || b2.probe_call_audio(active_mac))
                    .await
                    .unwrap_or_default();
                state.call_audio.hfp_active = probe.hfp_active;
                state.call_audio.a2dp_active = probe.a2dp_active;
                state.call_audio.mic_muted = probe.mic_muted;
                state.call_audio.call_volume = probe.call_volume.clamp(0.0, 1.0);
                state.call_audio.active_device_mac = probe.active_device_mac;

                let _ = state_tx.send(state.clone());
            }

            // Initial probe on startup.
            do_refresh(&mut state, &peers, &backend, &state_tx).await;

            let mut events_rx = peers.subscribe();
            let mut open_call_caps: HashMap<(PeerId, SessionGen), u64> = HashMap::new();

            loop {
                tokio::select! {
                    ev = events_rx.recv() => {
                        match ev {
                            Ok(PeerEvent::SessionEvent {
                                peer,
                                generation,
                                event: SessionEvent::CapabilityOpenRequested {
                                    request_id,
                                    capability_session_id,
                                    endpoint_id,
                                    capability_name,
                                    capability_major,
                                },
                            }) if capability_name == calls::CAPABILITY_NAME
                                && capability_major == calls::CAPABILITY_MAJOR =>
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
                                    open_call_caps.insert((peer, generation), capability_session_id);
                                }
                            }
                            Ok(PeerEvent::SessionEvent {
                                peer,
                                generation,
                                event: SessionEvent::CapabilityRecord {
                                    capability_session_id,
                                    type_url,
                                    payload,
                                },
                            }) if type_url == calls::STATE_TYPE_URL => {
                                open_call_caps.insert((peer, generation), capability_session_id);
                                if let Ok(cs) = calls::decode_state(&payload) {
                                    let phase = match calls::CallStatePhase::try_from(cs.phase) {
                                        Ok(calls::CallStatePhase::Ringing) => Some(CallPhase::Ringing),
                                        Ok(calls::CallStatePhase::Active) => Some(CallPhase::Active),
                                        Ok(calls::CallStatePhase::Held) => Some(CallPhase::Held),
                                        _ => None,
                                    };
                                    match phase {
                                        Some(p) => {
                                            state.call_audio.active_call = Some(ActiveCallInfo {
                                                call_id: cs.call_id,
                                                peer,
                                                caller_name: cs.caller_name,
                                                caller_number: cs.caller_number,
                                                phase: p,
                                                muted: cs.muted,
                                                audio_on_pc: cs.audio_on_pc,
                                                started_at_unix_ms: cs.started_at_unix_ms,
                                                can_answer: cs.can_answer,
                                                can_hangup: cs.can_hangup,
                                            });
                                        }
                                        None => {
                                            if state
                                                .call_audio
                                                .active_call
                                                .as_ref()
                                                .is_some_and(|c| c.peer == peer)
                                            {
                                                state.call_audio.active_call = None;
                                            }
                                        }
                                    }
                                    let _ = state_tx.send(state.clone());
                                }
                            }
                            Ok(PeerEvent::SessionEvent {
                                peer,
                                generation,
                                event: SessionEvent::CapabilityRecord {
                                    capability_session_id,
                                    type_url,
                                    payload,
                                },
                            }) if type_url == calls::BT_PAIR_STATUS_TYPE_URL => {
                                open_call_caps.insert((peer, generation), capability_session_id);
                                if let Ok(st) = calls::decode_bt_pair_status(&payload) {
                                    if !st.error.is_empty() {
                                        state.last_error = Some(st.error);
                                        state.pairing_peer = None;
                                        let b = backend.clone();
                                        let _ = tokio::task::spawn_blocking(move || b.finish_pairing()).await;
                                        let _ = state_tx.send(state.clone());
                                    } else if st.paired {
                                        let prev_paired: std::collections::HashSet<[u8; 6]> = state
                                            .devices
                                            .iter()
                                            .filter(|d| d.paired)
                                            .map(|d| d.address)
                                            .collect();
                                        state.pairing_peer = None;
                                        let b = backend.clone();
                                        let _ = tokio::task::spawn_blocking(move || b.finish_pairing()).await;
                                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                                        // Bind newly paired device (or name-matched device) to this peer and connect!
                                        let target_name = st.device_name.trim().to_ascii_lowercase();
                                        let newly_paired = state
                                            .devices
                                            .iter()
                                            .find(|d| d.paired && !prev_paired.contains(&d.address))
                                            .or_else(|| {
                                                if target_name.is_empty() {
                                                    None
                                                } else {
                                                    state.devices.iter().find(|d| {
                                                        d.paired
                                                            && d.name.trim().to_ascii_lowercase()
                                                                == target_name
                                                    })
                                                }
                                            })
                                            .map(|d| d.address);
                                        if let Some(mac) = newly_paired {
                                            state.peer_bindings.insert(peer, mac);
                                            let b2 = backend.clone();
                                            let _ = tokio::task::spawn_blocking(move || {
                                                b2.connect_device(mac)
                                            })
                                            .await;
                                            do_refresh(&mut state, &peers, &backend, &state_tx).await;
                                        }
                                    }
                                }
                            }
                            Ok(PeerEvent::Disconnected { peer, generation }) => {
                                if open_call_caps.remove(&(peer, generation)).is_some() {
                                    if state
                                        .call_audio
                                        .active_call
                                        .as_ref()
                                        .is_some_and(|c| c.peer == peer)
                                    {
                                        state.call_audio.active_call = None;
                                        let _ = state_tx.send(state.clone());
                                    }
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            _ => {}
                        }
                    }
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else { break };
                        match cmd {
                    BtCmd::Refresh(reply) => {
                        state.last_error = None;
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(());
                    }
                    BtCmd::SetPowered(on, reply) => {
                        let b = backend.clone();
                        let res = tokio::task::spawn_blocking(move || b.set_powered(on))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                        state.last_error = res.as_ref().err().cloned();
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(res);
                    }
                    BtCmd::BindPeer(peer, mac, reply) => {
                        state.peer_bindings.insert(peer, mac);
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(());
                    }
                    BtCmd::ConnectDevice(mac, reply) => {
                        let b = backend.clone();
                        let res = tokio::task::spawn_blocking(move || b.connect_device(mac))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                        state.last_error = res.as_ref().err().cloned();
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(res);
                    }
                    BtCmd::DisconnectDevice(mac, reply) => {
                        let b = backend.clone();
                        let res = tokio::task::spawn_blocking(move || b.disconnect_device(mac))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                        state.last_error = res.as_ref().err().cloned();
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(res);
                    }
                    BtCmd::ConnectPeer(peer, reply) => {
                        let Some(&mac) = state.peer_bindings.get(&peer) else {
                            let err = "no Bluetooth device linked to this peer".to_string();
                            state.last_error = Some(err.clone());
                            let _ = state_tx.send(state.clone());
                            let _ = reply.send(Err(err));
                            continue;
                        };
                        let b = backend.clone();
                        let res = tokio::task::spawn_blocking(move || b.connect_device(mac))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                        state.last_error = res.as_ref().err().cloned();
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(res);
                    }
                    BtCmd::DisconnectPeer(peer, reply) => {
                        let Some(&mac) = state.peer_bindings.get(&peer) else {
                            let _ = reply.send(Ok(()));
                            continue;
                        };
                        let b = backend.clone();
                        let res = tokio::task::spawn_blocking(move || b.disconnect_device(mac))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                        state.last_error = res.as_ref().err().cloned();
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(res);
                    }
                    BtCmd::SetCallAudioRoute(peer, route_to_pc, reply) => {
                        let Some(&mac) = state.peer_bindings.get(&peer) else {
                            let err = "no Bluetooth device linked to this peer".to_string();
                            state.last_error = Some(err.clone());
                            let _ = state_tx.send(state.clone());
                            let _ = reply.send(Err(err));
                            continue;
                        };
                        let b = backend.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            b.set_call_audio_route(mac, route_to_pc)
                        })
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                        if res.is_ok()
                            && let Some(call) = state.call_audio.active_call.as_mut()
                            && call.peer == peer
                        {
                            call.audio_on_pc = route_to_pc;
                        }
                        state.last_error = res.as_ref().err().cloned();
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(res);
                    }
                    BtCmd::SetMicMuted(muted, reply) => {
                        let b = backend.clone();
                        let res = tokio::task::spawn_blocking(move || b.set_mic_muted(muted))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                        state.last_error = res.as_ref().err().cloned();
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(res);
                    }
                    BtCmd::SetCallVolume(vol, reply) => {
                        let clamped = vol.clamp(0.0, 1.0);
                        let b = backend.clone();
                        let res = tokio::task::spawn_blocking(move || b.set_call_volume(clamped))
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()));
                        state.last_error = res.as_ref().err().cloned();
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(res);
                    }
                    BtCmd::SetActiveCall(call, reply) => {
                        state.call_audio.active_call = call;
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(());
                    }
                    BtCmd::SendCallCommand {
                        peer,
                        call_id,
                        action,
                        muted,
                        audio_on_pc,
                        phone_number,
                        reply,
                    } => {
                        let send_res = async {
                            let Some((cur_gen, session)) =
                                peers.session_for(peer, LinkPreference::Fastest).await.ok().flatten()
                            else {
                                return Err("peer not connected".to_string());
                            };
                            let cid = match open_call_caps.get(&(peer, cur_gen)).copied() {
                                Some(c) => c,
                                None => {
                                    crate::wire::ensure_capability_open(
                                        &peers,
                                        peer,
                                        cur_gen,
                                        &session,
                                        calls::CAPABILITY_NAME,
                                        calls::CAPABILITY_MAJOR,
                                        &mut open_call_caps,
                                    )
                                    .await?
                                }
                            };
                            let payload = calls::encode_command(calls::CallCommand {
                                call_id,
                                action: action as i32,
                                muted,
                                audio_on_pc,
                                phone_number,
                            });
                            session
                                .send_record(cid, calls::COMMAND_TYPE_URL, payload)
                                .await
                                .map_err(|e| e.to_string())
                        }
                        .await;
                        if send_res.is_ok()
                            && let Some(call) = state.call_audio.active_call.as_mut()
                            && call.peer == peer
                        {
                            match action {
                                calls::CallCommandAction::SetMute => call.muted = muted,
                                calls::CallCommandAction::SetAudioRoute => {
                                    call.audio_on_pc = audio_on_pc;
                                }
                                _ => {}
                            }
                        }
                        state.last_error = send_res.as_ref().err().cloned();
                        let _ = state_tx.send(state.clone());
                        let _ = reply.send(send_res);
                    }
                    BtCmd::StartPairing {
                        peer,
                        timeout_secs,
                        reply,
                    } => {
                        let b = backend.clone();
                        let begin_res =
                            tokio::task::spawn_blocking(move || b.begin_pairing(timeout_secs))
                                .await
                                .unwrap_or_else(|e| Err(e.to_string()));
                        let res = match begin_res {
                            Err(e) => Err(e),
                            Ok((adapter_mac, adapter_name)) => {
                                state.pairing_peer = Some(peer);
                                let _ = state_tx.send(state.clone());
                                let send_res = async {
                                    let Some((cur_gen, session)) = peers
                                        .session_for(peer, LinkPreference::Fastest)
                                        .await
                                        .ok()
                                        .flatten()
                                    else {
                                        return Err("peer not connected over Anchor".to_string());
                                    };
                                    let cid = match open_call_caps.get(&(peer, cur_gen)).copied() {
                                        Some(c) => c,
                                        None => {
                                            crate::wire::ensure_capability_open(
                                                &peers,
                                                peer,
                                                cur_gen,
                                                &session,
                                                calls::CAPABILITY_NAME,
                                                calls::CAPABILITY_MAJOR,
                                                &mut open_call_caps,
                                            )
                                            .await?
                                        }
                                    };
                                    let payload =
                                        calls::encode_bt_pair_offer(calls::BluetoothPairOffer {
                                            adapter_mac: format_mac(adapter_mac),
                                            adapter_name,
                                            timeout_secs,
                                        });
                                    session
                                        .send_record(cid, calls::BT_PAIR_OFFER_TYPE_URL, payload)
                                        .await
                                        .map_err(|e| e.to_string())
                                }
                                .await;
                                if send_res.is_err() {
                                    state.pairing_peer = None;
                                    let b2 = backend.clone();
                                    let _ = tokio::task::spawn_blocking(move || b2.finish_pairing())
                                        .await;
                                }
                                send_res
                            }
                        };
                        state.last_error = res.as_ref().err().cloned();
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(res);
                    }
                    BtCmd::CancelPairing(reply) => {
                        state.pairing_peer = None;
                        let b = backend.clone();
                        let _ = tokio::task::spawn_blocking(move || b.finish_pairing()).await;
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(());
                    }
                    BtCmd::SetAutoRouteAudio(enabled, reply) => {
                        state.auto_route_audio = enabled;
                        // Immediately apply to any currently connected bound device so toggling
                        // Off releases PC audio right away and toggling On enables audio-gateway.
                        let connected_macs: Vec<[u8; 6]> = state
                            .peer_bindings
                            .values()
                            .copied()
                            .filter(|mac| {
                                state
                                    .devices
                                    .iter()
                                    .any(|d| d.address == *mac && d.connected)
                            })
                            .collect();
                        for mac in connected_macs {
                            let b = backend.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                b.set_call_audio_route(mac, enabled)
                            })
                            .await;
                        }
                        do_refresh(&mut state, &peers, &backend, &state_tx).await;
                        let _ = reply.send(());
                    }
                    BtCmd::ClearError => {
                        state.last_error = None;
                        let _ = state_tx.send(state.clone());
                    }
                }
                    }
                }
            }
        });

        Self { cmd_tx, state_rx }
    }

    pub fn watch(&self) -> watch::Receiver<BluetoothState> {
        self.state_rx.clone()
    }

    pub fn state(&self) -> BluetoothState {
        self.state_rx.borrow().clone()
    }

    pub async fn refresh(&self) {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(BtCmd::Refresh(tx)).await;
        let _ = rx.await;
    }

    pub async fn set_powered(&self, powered: bool) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::SetPowered(powered, tx))
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    pub async fn bind_peer(&self, peer: PeerId, mac: [u8; 6]) {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(BtCmd::BindPeer(peer, mac, tx)).await;
        let _ = rx.await;
    }

    pub async fn connect_device(&self, mac: [u8; 6]) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::ConnectDevice(mac, tx))
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    pub async fn disconnect_device(&self, mac: [u8; 6]) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::DisconnectDevice(mac, tx))
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    pub async fn connect_peer(&self, peer: PeerId) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::ConnectPeer(peer, tx))
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    pub async fn disconnect_peer(&self, peer: PeerId) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::DisconnectPeer(peer, tx))
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    pub async fn set_call_audio_route(&self, peer: PeerId, route_to_pc: bool) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::SetCallAudioRoute(peer, route_to_pc, tx))
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    pub async fn set_mic_muted(&self, muted: bool) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::SetMicMuted(muted, tx))
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    pub async fn set_call_volume(&self, volume: f32) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::SetCallVolume(volume, tx))
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    pub async fn set_active_call(&self, call: Option<ActiveCallInfo>) {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(BtCmd::SetActiveCall(call, tx)).await;
        let _ = rx.await;
    }

    pub async fn send_call_command(
        &self,
        peer: PeerId,
        call_id: impl Into<String>,
        action: calls::CallCommandAction,
        muted: bool,
        audio_on_pc: bool,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::SendCallCommand {
                peer,
                call_id: call_id.into(),
                action,
                muted,
                audio_on_pc,
                phone_number: String::new(),
                reply: tx,
            })
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    /// Place an outgoing call on `peer` to `phone_number` via `org.anchor.calls@1`.
    pub async fn dial_call(
        &self,
        peer: PeerId,
        phone_number: impl Into<String>,
    ) -> Result<(), String> {
        let sanitized = sanitize_phone_number(&phone_number.into())?;
        let bt_state = self.state();
        let audio_on_pc = bt_state.auto_route_audio
            && bt_state.device_for_peer(peer).is_some_and(|d| d.connected);
        if audio_on_pc {
            let _ = self.set_call_audio_route(peer, true).await;
        }
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::SendCallCommand {
                peer,
                call_id: String::new(),
                action: calls::CallCommandAction::Dial,
                muted: false,
                audio_on_pc,
                phone_number: sanitized,
                reply: tx,
            })
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    /// End an active or ringing call on `peer` via `org.anchor.calls@1`.
    pub async fn end_call(
        &self,
        peer: PeerId,
        call_id: Option<String>,
    ) -> Result<(), String> {
        let resolved_call_id = call_id.unwrap_or_else(|| {
            self.state()
                .call_audio
                .active_call
                .filter(|c| c.peer == peer)
                .map(|c| c.call_id)
                .unwrap_or_default()
        });
        self.send_call_command(
            peer,
            resolved_call_id,
            calls::CallCommandAction::Hangup,
            false,
            false,
        )
        .await
    }

    pub async fn start_bluetooth_pairing(
        &self,
        peer: PeerId,
        timeout_secs: u32,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(BtCmd::StartPairing {
                peer,
                timeout_secs,
                reply: tx,
            })
            .await
            .map_err(|_| "bluetooth actor closed".to_string())?;
        rx.await.map_err(|_| "bluetooth actor closed".to_string())?
    }

    pub async fn cancel_bluetooth_pairing(&self) {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(BtCmd::CancelPairing(tx)).await;
        let _ = rx.await;
    }

    pub async fn set_auto_route_audio(&self, enabled: bool) {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(BtCmd::SetAutoRouteAudio(enabled, tx)).await;
        let _ = rx.await;
    }

    pub async fn clear_error(&self) {
        let _ = self.cmd_tx.send(BtCmd::ClearError).await;
    }
}

/// Validate and sanitize a dialable phone number before sending a `Dial` command.
pub fn sanitize_phone_number(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("phone number cannot be empty".to_string());
    }
    let valid_chars = trimmed.chars().all(|c| {
        c.is_ascii_digit()
            || matches!(c, '+' | '*' | '#' | '-' | '(' | ')' | '.' | ',' | ';' | ' ')
    });
    if !valid_chars || !trimmed.chars().any(|c| c.is_ascii_digit()) {
        return Err("enter a valid phone number".to_string());
    }
    Ok(trimmed.to_string())
}

/// Load persisted `PeerId -> Bluetooth MAC` bindings from disk (line format: `<hex64>=AA:BB:CC:DD:EE:FF`).
pub fn load_peer_bindings(path: &std::path::Path) -> HashMap<PeerId, [u8; 6]> {
    let mut map = HashMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return map;
    };
    for line in text.lines() {
        let Some((id_hex, mac_str)) = line.trim().split_once('=') else {
            continue;
        };
        if id_hex.len() != 64 {
            continue;
        }
        let mut id = [0u8; 32];
        let mut ok = true;
        for i in 0..32 {
            match u8::from_str_radix(&id_hex[i * 2..i * 2 + 2], 16) {
                Ok(b) => id[i] = b,
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && let Some(mac) = parse_mac(mac_str) {
            map.insert(PeerId(id), mac);
        }
    }
    map
}

/// Persist `PeerId -> Bluetooth MAC` bindings atomically.
pub fn save_peer_bindings(
    path: &std::path::Path,
    bindings: &HashMap<PeerId, [u8; 6]>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut lines: Vec<String> = bindings
        .iter()
        .map(|(pid, mac)| {
            let hex: String = pid.0.iter().map(|b| format!("{b:02x}")).collect();
            format!("{hex}={}", format_mac(*mac))
        })
        .collect();
    lines.sort();
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, lines.join("\n"))?;
    std::fs::rename(tmp, path)
}
