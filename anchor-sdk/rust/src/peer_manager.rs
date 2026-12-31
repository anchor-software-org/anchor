//! Actor-backed symmetric, multi-link `PeerManager` for Anchor v2.
//!
//! Callers hold a cheap-to-clone `PeersHandle` with zero `Arc<Mutex<_>>` in the
//! public API. Internally, a single actor task owns the peer graph, resolves
//! simultaneous dials deterministically, tags every active link with a
//! monotonic `SessionGen`, routes capabilities by `LinkPreference`, supports
//! direct IPv4/IPv6 pairing, and enforces live revocation on unpair.

use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    sync::{Arc, RwLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::{
    AcceptedSession, AnchorEndpoint, EndpointConfig, EndpointError, NODE_ID_BYTES, PairingOutcome,
    PairingSession, SHA256_BYTES, Session, SessionError, SessionEvent, pairing, v2,
};

/// 32-byte authenticated peer identity (matches `anchor.v2.NodeId`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct PeerId(pub [u8; NODE_ID_BYTES]);

impl PeerId {
    pub fn as_bytes(&self) -> &[u8; NODE_ID_BYTES] {
        &self.0
    }
}

/// Monotonic local generation counter for a peer's active link session.
/// Events from `generation < current` are stale and ignored.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct SessionGen(pub u64);

/// Transport link classification ordered from highest to lowest default priority.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum LinkKind {
    /// Preferred over Wi-Fi when both reach the same peer.
    UsbTether = 0,
    LanWifi = 1,
    /// Tailscale, WireGuard, or other overlay IP networks.
    Overlay = 2,
    /// User-entered IPv4/IPv6 address.
    Manual = 3,
    /// Native Bluetooth RFCOMM/HFP link (Layer 1 transport slot).
    Bluetooth = 4,
}

impl LinkKind {
    pub fn label(self) -> &'static str {
        match self {
            LinkKind::UsbTether => "USB",
            LinkKind::LanWifi | LinkKind::Overlay | LinkKind::Manual => "Wi-Fi",
            LinkKind::Bluetooth => "Bluetooth",
        }
    }

    pub fn is_bluetooth(self) -> bool {
        matches!(self, LinkKind::Bluetooth)
    }

    pub fn is_quic(self) -> bool {
        !self.is_bluetooth()
    }
}

/// Addressable endpoint for a peer across pluggable Layer 1 transports.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PeerEndpoint {
    Udp(SocketAddr),
    BluetoothRfcomm { mac: [u8; 6], channel: u8 },
}

/// Per-capability link routing policy evaluated by `PeerManager` (Layer 2).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LinkPreference {
    /// Pick the highest-priority active link (UsbTether -> LanWifi -> Overlay -> Manual -> Bluetooth).
    #[default]
    Fastest,
    /// Require a QUIC/IP link (screen sharing, camera, bulk files).
    QuicOnly,
    /// Prefer Bluetooth when available (e.g. call audio / HFP coordination), falling back to QUIC.
    PreferBluetooth,
    /// Pin strictly to a Bluetooth link.
    BluetoothOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerAddress {
    pub endpoint: PeerEndpoint,
    pub kind: LinkKind,
    pub last_seen_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrustState {
    Untrusted,
    PairingPending,
    Trusted,
    Revoked,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PeerConnectionState {
    Offline,
    Connecting,
    Connected {
        generation: SessionGen,
        active_link: LinkKind,
    },
    Disconnected,
}

/// Immutable, UI-ready snapshot of a known peer.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerSnapshot {
    pub id: PeerId,
    pub display_name: String,
    pub device_kind: i32,
    pub trust: TrustState,
    pub connection: PeerConnectionState,
    pub active_links: Vec<LinkKind>,
    pub addresses: Vec<PeerAddress>,
    pub endpoints: Vec<v2::EndpointAdvertisement>,
}

impl PeerSnapshot {
    /// Returns true if this peer currently advertises `(capability_name, major)`.
    pub fn has_capability(&self, capability_name: &str, major: u32) -> bool {
        self.endpoints.iter().any(|ep| {
            ep.capabilities
                .iter()
                .any(|cap| cap.name == capability_name && cap.major == major)
        })
    }

    /// Returns true unless this peer's advertisement rules the capability out.
    ///
    /// Android advertises no endpoints and opens each capability itself, so an
    /// empty list means "unknown", not "unsupported".
    pub fn may_support(&self, capability_name: &str, major: u32) -> bool {
        self.endpoints.is_empty() || self.has_capability(capability_name, major)
    }
}

/// Trusted peer credential material stored by the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedPeer {
    pub id: PeerId,
    pub display_name: String,
    pub device_kind: i32,
    pub certificate_fingerprint: [u8; SHA256_BYTES],
    pub server_name: String,
}

/// Incoming pairing request awaiting local user approval or rejection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingPairingInfo {
    pub pairing_id: u64,
    pub peer_id: PeerId,
    pub display_name: String,
    pub device_kind: i32,
    pub certificate_fingerprint: [u8; SHA256_BYTES],
    /// Show this to the user. The other device shows the same number.
    pub number: String,
    pub transcript_hash: [u8; SHA256_BYTES],
    pub remote_addr: Option<SocketAddr>,
}

#[derive(Clone, Debug)]
pub enum PeerEvent {
    Connected {
        peer: PeerId,
        generation: SessionGen,
        link: LinkKind,
    },
    Disconnected {
        peer: PeerId,
        generation: SessionGen,
    },
    Revoked {
        peer: PeerId,
    },
    PairingRequested(IncomingPairingInfo),
    /// The device gave up before it was answered, so it can't be approved anymore.
    PairingWithdrawn {
        pairing_id: u64,
    },
    SessionEvent {
        peer: PeerId,
        generation: SessionGen,
        event: SessionEvent,
    },
}

#[derive(Debug, Error)]
pub enum PeerError {
    #[error("endpoint error: {0}")]
    Endpoint(#[from] EndpointError),
    #[error("session error: {0}")]
    Session(#[from] SessionError),
    #[error("peer is not trusted")]
    Untrusted,
    #[error("peer has been revoked")]
    Revoked,
    #[error("peer has no known reachable address")]
    NoAddress,
    #[error("peer is not connected")]
    NotConnected,
    #[error("pairing request {0} not found or already resolved")]
    UnknownPairingRequest(u64),
    #[error("pairing was rejected by the remote peer")]
    PairingRejected,
    #[error("peer manager has shut down")]
    Closed,
}

/// Connection direction used for deterministic simultaneous-dial resolution.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DialDirection {
    Outbound,
    Inbound,
}

/// Deterministic tie-breaker when both peers dial each other simultaneously:
/// the peer with the lexicographically smaller `PeerId` keeps its `Outbound`
/// connection; the peer with the larger `PeerId` keeps its `Inbound`
/// connection. Both sides agree without any extra round-trip.
pub fn simultaneous_dial_winner(local: PeerId, remote: PeerId) -> DialDirection {
    if local < remote {
        DialDirection::Outbound
    } else {
        DialDirection::Inbound
    }
}

/// Bounded exponential backoff with deterministic jitter input (`jitter_unit` in 0.0..=1.0).
pub fn reconnect_backoff(attempt: u32, jitter_unit: f64) -> Duration {
    const BASE_MS: u64 = 250;
    const MAX_MS: u64 = 30_000;
    let shift = attempt.min(10);
    let raw = BASE_MS.saturating_mul(1u64 << shift).min(MAX_MS);
    let clamped_jitter = jitter_unit.clamp(0.0, 1.0);
    let jittered = (raw as f64 * (0.75 + 0.5 * clamped_jitter)) as u64;
    Duration::from_millis(jittered.min(MAX_MS))
}

// ── Pure deterministic multi-link state machine (zero sockets, zero async) ──

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum TransportSlot {
    Quic,
    Bluetooth,
}

impl From<LinkKind> for TransportSlot {
    fn from(kind: LinkKind) -> Self {
        if kind.is_bluetooth() {
            TransportSlot::Bluetooth
        } else {
            TransportSlot::Quic
        }
    }
}

struct ActiveSlot {
    generation: SessionGen,
    direction: DialDirection,
    link: LinkKind,
    remote_incarnation: u64,
    remote_dial_seq: u64,
    session: Option<Session>,
}

struct PeerEntry {
    id: PeerId,
    display_name: String,
    device_kind: i32,
    trust: TrustState,
    fingerprint: Option<[u8; SHA256_BYTES]>,
    server_name: String,
    addresses: Vec<PeerAddress>,
    endpoints: Vec<v2::EndpointAdvertisement>,
    connecting: bool,
    /// Concurrent active links per transport class (e.g. Quic + Bluetooth).
    active_links: HashMap<TransportSlot, ActiveSlot>,
}

impl PeerEntry {
    fn best_link(&self, pref: LinkPreference) -> Option<&ActiveSlot> {
        let quic = self.active_links.get(&TransportSlot::Quic);
        let bt = self.active_links.get(&TransportSlot::Bluetooth);
        match pref {
            LinkPreference::Fastest => quic.or(bt),
            LinkPreference::QuicOnly => quic,
            LinkPreference::PreferBluetooth => bt.or(quic),
            LinkPreference::BluetoothOnly => bt,
        }
    }

    fn snapshot(&self) -> PeerSnapshot {
        let mut links: Vec<LinkKind> = self.active_links.values().map(|s| s.link).collect();
        links.sort();
        let connection = if let Some(primary) = self.best_link(LinkPreference::Fastest) {
            PeerConnectionState::Connected {
                generation: primary.generation,
                active_link: primary.link,
            }
        } else if self.connecting {
            PeerConnectionState::Connecting
        } else if self.addresses.is_empty() {
            PeerConnectionState::Offline
        } else {
            PeerConnectionState::Disconnected
        };
        PeerSnapshot {
            id: self.id,
            display_name: self.display_name.clone(),
            device_kind: self.device_kind,
            trust: self.trust,
            connection,
            active_links: links,
            addresses: self.addresses.clone(),
            endpoints: self.endpoints.clone(),
        }
    }

    fn merge_address(&mut self, endpoint: PeerEndpoint, kind: LinkKind, now_ms: u64) {
        if let Some(existing) = self.addresses.iter_mut().find(|a| a.endpoint == endpoint) {
            existing.kind = existing.kind.min(kind);
            existing.last_seen_ms = now_ms;
        } else {
            self.addresses.push(PeerAddress {
                endpoint,
                kind,
                last_seen_ms: now_ms,
            });
        }
        // Keep highest-priority link kinds first, breaking ties by most recently seen.
        self.addresses
            .sort_by(|a, b| a.kind.cmp(&b.kind).then(b.last_seen_ms.cmp(&a.last_seen_ms)));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum InstallDecision {
    /// New session became active with this generation. Any returned `replaced`
    /// session should be closed cleanly by the caller.
    Installed {
        generation: SessionGen,
        replaced: Option<SessionGen>,
    },
    /// Rejected because peer is untrusted/revoked or lost a simultaneous-dial tie-break.
    Rejected,
}

/// Pure peer-graph state machine — no Tokio tasks, no sockets, 100% deterministic.
pub struct PeerTable {
    local_id: PeerId,
    next_gen: u64,
    peers: HashMap<PeerId, PeerEntry>,
}

impl PeerTable {
    pub fn new(local_id: PeerId) -> Self {
        Self {
            local_id,
            next_gen: 1,
            peers: HashMap::new(),
        }
    }

    pub fn add_trusted(&mut self, trusted: TrustedPeer) {
        let entry = self.peers.entry(trusted.id).or_insert_with(|| PeerEntry {
            id: trusted.id,
            display_name: trusted.display_name.clone(),
            device_kind: trusted.device_kind,
            trust: TrustState::Trusted,
            fingerprint: Some(trusted.certificate_fingerprint),
            server_name: trusted.server_name.clone(),
            addresses: Vec::new(),
            endpoints: Vec::new(),
            connecting: false,
            active_links: HashMap::new(),
        });
        entry.display_name = trusted.display_name;
        entry.device_kind = trusted.device_kind;
        entry.trust = TrustState::Trusted;
        entry.fingerprint = Some(trusted.certificate_fingerprint);
        entry.server_name = trusted.server_name;
    }

    /// Record a discovered or manually entered endpoint candidate.
    /// Discovery NEVER upgrades a peer's trust state (including revoked peers).
    pub fn record_address(
        &mut self,
        id: PeerId,
        display_name: Option<String>,
        device_kind: Option<i32>,
        endpoint: PeerEndpoint,
        kind: LinkKind,
        now_ms: u64,
    ) {
        // Guard against stale/legacy mDNS announcements that advertised a peer's
        // TLS certificate fingerprint as its `node_id`: never create a duplicate
        // untrusted ghost entry when that exact fingerprint already belongs to a
        // trusted peer.
        if !self.peers.contains_key(&id)
            && self
                .peers
                .values()
                .any(|p| p.trust == TrustState::Trusted && p.fingerprint == Some(id.0))
        {
            return;
        }
        let entry = self.peers.entry(id).or_insert_with(|| PeerEntry {
            id,
            display_name: display_name.clone().unwrap_or_default(),
            device_kind: device_kind.unwrap_or(0),
            trust: TrustState::Untrusted,
            fingerprint: None,
            server_name: "anchor.local".into(),
            addresses: Vec::new(),
            endpoints: Vec::new(),
            connecting: false,
            active_links: HashMap::new(),
        });
        if let Some(name) = display_name
            && !name.is_empty()
            && entry.trust == TrustState::Untrusted
        {
            entry.display_name = name;
        }
        if let Some(dk) = device_kind
            && entry.trust == TrustState::Untrusted
        {
            entry.device_kind = dk;
        }
        entry.merge_address(endpoint, kind, now_ms);
    }

    /// Install an authenticated link session, enforcing trust pinning and
    /// per-transport-class deterministic simultaneous-dial tie-breaking.
    pub fn install_session(
        &mut self,
        id: PeerId,
        presented_fingerprint: [u8; SHA256_BYTES],
        direction: DialDirection,
        link: LinkKind,
        endpoints: Vec<v2::EndpointAdvertisement>,
        session: Option<Session>,
    ) -> (InstallDecision, Option<Session>) {
        let (inc, seq) = session
            .as_ref()
            .map(|s| (s.peer().incarnation, s.peer().dial_seq))
            .unwrap_or((0, 0));
        self.install_session_with_epoch(
            id,
            presented_fingerprint,
            direction,
            link,
            endpoints,
            session,
            inc,
            seq,
        )
    }

    /// Install a session using Lamport-style `(remote_incarnation, remote_dial_seq)`
    /// conflict resolution — zero wall-clock timers or heuristics:
    /// - Different non-zero `remote_incarnation`: peer restarted -> always replace zombie.
    /// - Same `remote_incarnation`, strictly higher `remote_dial_seq`: peer dropped old
    ///   link and reconnected -> always replace zombie.
    /// - Same `remote_incarnation`, strictly lower `remote_dial_seq`: stale delayed
    ///   handshake -> reject.
    /// - Same `(remote_incarnation, remote_dial_seq)` (or legacy peer while `connecting`):
    ///   genuine simultaneous dial -> antisymmetric `local_id < remote_id` tie-breaker.
    #[allow(clippy::too_many_arguments)]
    pub fn install_session_with_epoch(
        &mut self,
        id: PeerId,
        presented_fingerprint: [u8; SHA256_BYTES],
        direction: DialDirection,
        link: LinkKind,
        endpoints: Vec<v2::EndpointAdvertisement>,
        session: Option<Session>,
        remote_incarnation: u64,
        remote_dial_seq: u64,
    ) -> (InstallDecision, Option<Session>) {
        let Some(entry) = self.peers.get_mut(&id) else {
            return (InstallDecision::Rejected, session);
        };
        if entry.trust != TrustState::Trusted || entry.fingerprint != Some(presented_fingerprint) {
            return (InstallDecision::Rejected, session);
        }

        let slot_key = TransportSlot::from(link);
        let mut replaced_session = None;
        let mut replaced_gen = None;

        if let Some(existing) = entry.active_links.get(&slot_key) {
            if remote_incarnation != 0 && existing.remote_incarnation != 0 {
                if remote_incarnation == existing.remote_incarnation {
                    if remote_dial_seq < existing.remote_dial_seq {
                        return (InstallDecision::Rejected, session);
                    }
                    if remote_dial_seq == existing.remote_dial_seq
                        && existing.direction != direction
                    {
                        let winner = simultaneous_dial_winner(self.local_id, id);
                        if direction != winner {
                            return (InstallDecision::Rejected, session);
                        }
                    }
                }
                // Different incarnation OR strictly newer dial_seq -> always replace zombie!
            } else if existing.direction != direction {
                // Legacy peer (incarnation == 0): only tie-break if we have an outbound dial
                // in flight (`connecting`) or if the new session is Outbound losing to Inbound.
                if entry.connecting || direction == DialDirection::Outbound {
                    let winner = simultaneous_dial_winner(self.local_id, id);
                    if direction != winner {
                        return (InstallDecision::Rejected, session);
                    }
                }
                // Otherwise an Inbound reconnect from a legacy peer when we aren't dialing
                // replaces our stale Outbound zombie session.
            }
            replaced_gen = Some(existing.generation);
        }

        let generation = SessionGen(self.next_gen);
        self.next_gen += 1;

        if let Some(old) = entry.active_links.insert(
            slot_key,
            ActiveSlot {
                generation,
                direction,
                link,
                remote_incarnation,
                remote_dial_seq,
                session,
            },
        ) {
            replaced_session = old.session;
        }
        entry.connecting = false;
        if !endpoints.is_empty() {
            entry.endpoints = endpoints;
        }

        (
            InstallDecision::Installed {
                generation,
                replaced: replaced_gen,
            },
            replaced_session,
        )
    }

    /// Install or remove a native Bluetooth link (HFP/A2DP/RFCOMM) on `TransportSlot::Bluetooth`
    /// without disturbing any concurrent QUIC session on `TransportSlot::Quic`.
    /// Returns `Some((gen, connected))` only when the Bluetooth slot state actually changed.
    pub fn set_bluetooth_link(
        &mut self,
        id: PeerId,
        mac: [u8; 6],
        connected: bool,
        now_ms: u64,
    ) -> Option<(SessionGen, bool)> {
        let entry = self.peers.get_mut(&id)?;
        if entry.trust != TrustState::Trusted {
            return None;
        }
        entry.merge_address(
            PeerEndpoint::BluetoothRfcomm { mac, channel: 1 },
            LinkKind::Bluetooth,
            now_ms,
        );
        if connected {
            if entry.active_links.contains_key(&TransportSlot::Bluetooth) {
                return None;
            }
            self.next_gen = self.next_gen.saturating_add(1);
            let generation = SessionGen(self.next_gen);
            entry.active_links.insert(
                TransportSlot::Bluetooth,
                ActiveSlot {
                    generation,
                    direction: DialDirection::Outbound,
                    link: LinkKind::Bluetooth,
                    remote_incarnation: 0,
                    remote_dial_seq: 0,
                    session: None,
                },
            );
            Some((generation, true))
        } else {
            let removed = entry.active_links.remove(&TransportSlot::Bluetooth)?;
            if entry.active_links.is_empty() {
                entry.endpoints.clear();
            }
            Some((removed.generation, false))
        }
    }

    /// Mark a link disconnected. Returns `true` only if `generation` matches an
    /// active link slot (stale disconnect callbacks are ignored).
    pub fn mark_disconnected(&mut self, id: PeerId, generation: SessionGen) -> bool {
        let Some(entry) = self.peers.get_mut(&id) else {
            return false;
        };
        let matching_slot = entry
            .active_links
            .iter()
            .find(|(_, slot)| slot.generation == generation)
            .map(|(k, _)| *k);
        if let Some(slot_key) = matching_slot {
            entry.active_links.remove(&slot_key);
            if entry.active_links.is_empty() {
                entry.endpoints.clear();
            }
            true
        } else {
            false
        }
    }

    /// Transition a known peer's connecting flag (no-op if not `Trusted`).
    pub fn set_connecting(&mut self, id: PeerId, connecting: bool) {
        if let Some(entry) = self.peers.get_mut(&id)
            && entry.trust == TrustState::Trusted
        {
            entry.connecting = connecting;
        }
    }

    /// Mark an `Untrusted` peer as `PairingPending`. Never downgrades `Trusted`
    /// and never un-revokes a `Revoked` peer.
    pub fn set_pairing_pending(&mut self, id: PeerId) {
        if let Some(entry) = self.peers.get_mut(&id)
            && entry.trust == TrustState::Untrusted
        {
            entry.trust = TrustState::PairingPending;
        }
    }

    /// Immediately revoke trust and evict ALL active links (QUIC + Bluetooth).
    pub fn revoke(&mut self, id: PeerId) -> Vec<(SessionGen, Option<Session>)> {
        let Some(entry) = self.peers.get_mut(&id) else {
            return Vec::new();
        };
        entry.trust = TrustState::Revoked;
        entry.fingerprint = None;
        entry.connecting = false;
        entry.endpoints.clear();
        entry
            .active_links
            .drain()
            .map(|(_, slot)| (slot.generation, slot.session))
            .collect()
    }

    pub fn snapshots(&self) -> Vec<PeerSnapshot> {
        let mut out: Vec<_> = self.peers.values().map(PeerEntry::snapshot).collect();
        out.sort_by_key(|p| p.id);
        out
    }

    pub fn snapshot(&self, id: PeerId) -> Option<PeerSnapshot> {
        self.peers.get(&id).map(PeerEntry::snapshot)
    }

    pub fn trusted_peers(&self) -> Vec<TrustedPeer> {
        let mut out: Vec<TrustedPeer> = self
            .peers
            .values()
            .filter_map(|e| {
                if e.trust == TrustState::Trusted {
                    Some(TrustedPeer {
                        id: e.id,
                        display_name: e.display_name.clone(),
                        device_kind: e.device_kind,
                        certificate_fingerprint: e.fingerprint?,
                        server_name: e.server_name.clone(),
                    })
                } else {
                    None
                }
            })
            .collect();
        out.sort_by_key(|p| p.id);
        out
    }

    /// Resolve the best active link for a peer given a capability's `LinkPreference`.
    pub fn select_link(&self, id: PeerId, pref: LinkPreference) -> Option<(SessionGen, LinkKind)> {
        let slot = self.peers.get(&id)?.best_link(pref)?;
        Some((slot.generation, slot.link))
    }

    pub fn session_for(&self, id: PeerId, pref: LinkPreference) -> Option<(SessionGen, Session)> {
        let slot = self.peers.get(&id)?.best_link(pref)?;
        Some((slot.generation, slot.session.clone()?))
    }

    fn quic_dial_targets(
        &self,
        id: PeerId,
    ) -> Result<(Vec<(SocketAddr, LinkKind)>, [u8; SHA256_BYTES], String), PeerError> {
        let entry = self.peers.get(&id).ok_or(PeerError::Untrusted)?;
        match entry.trust {
            TrustState::Revoked => return Err(PeerError::Revoked),
            TrustState::Trusted => {}
            _ => return Err(PeerError::Untrusted),
        }
        let fp = entry.fingerprint.ok_or(PeerError::Untrusted)?;
        let udp_targets: Vec<(SocketAddr, LinkKind)> = entry
            .addresses
            .iter()
            .filter_map(|a| match a.endpoint {
                PeerEndpoint::Udp(addr) => Some((addr, a.kind)),
                PeerEndpoint::BluetoothRfcomm { .. } => None,
            })
            .collect();
        if udp_targets.is_empty() {
            return Err(PeerError::NoAddress);
        }
        Ok((udp_targets, fp, entry.server_name.clone()))
    }
}

// ── Live Actor & Cheap-to-Clone `PeersHandle` ───────────────────────────────

struct PendingInboundPairing {
    info: IncomingPairingInfo,
    session: PairingSession,
}

enum ActorCmd {
    AddTrusted(TrustedPeer, oneshot::Sender<()>),
    RecordAddress {
        id: PeerId,
        display_name: Option<String>,
        device_kind: Option<i32>,
        endpoint: PeerEndpoint,
        kind: LinkKind,
    },
    Connect(PeerId, oneshot::Sender<Result<SessionGen, PeerError>>),
    Disconnect(PeerId, oneshot::Sender<()>),
    Unpair(PeerId, oneshot::Sender<()>),
    GetSession {
        peer: PeerId,
        pref: LinkPreference,
        reply: oneshot::Sender<Option<(SessionGen, Session)>>,
    },
    ListTrusted(oneshot::Sender<Vec<TrustedPeer>>),
    PairAddress {
        addr: SocketAddr,
        reply: oneshot::Sender<Result<PeerId, PeerError>>,
    },
    RespondToPairing {
        pairing_id: u64,
        accept: bool,
        reply: oneshot::Sender<Result<(), PeerError>>,
    },
    InboundSession {
        session: Session,
    },
    InboundPairing {
        session: PairingSession,
        remote_addr: SocketAddr,
    },
    PairingClosed(u64),
    SessionDisconnected {
        peer: PeerId,
        generation: SessionGen,
    },
    SetBluetoothLink {
        peer: PeerId,
        mac: [u8; 6],
        connected: bool,
        reply: oneshot::Sender<bool>,
    },
    Shutdown(oneshot::Sender<()>),
}

/// Cheap-to-clone actor handle for Anchor's peer graph and active links.
/// No `Arc<Mutex<_>>` is ever exposed to callers or UI code.
#[derive(Clone)]
pub struct PeersHandle {
    local_id: PeerId,
    local_addr: SocketAddr,
    cmd_tx: mpsc::Sender<ActorCmd>,
    state_rx: watch::Receiver<Vec<PeerSnapshot>>,
    events_tx: broadcast::Sender<PeerEvent>,
    answered: AnsweredCapabilities,
}

/// Capabilities to open as soon as a peer asks.
type AnsweredCapabilities = Arc<RwLock<HashSet<(String, u32)>>>;

impl PeersHandle {
    /// Start a live `PeerManager` actor bound to `config`.
    pub fn start(config: EndpointConfig) -> Result<Self, EndpointError> {
        let local_id = PeerId(config.session_identity.node_id);
        let local_display_name = config.session_identity.display_name.clone();
        let local_device_kind = config.session_identity.device_kind;
        let local_cert_der = config.identity.certificate_der()?;
        let local_cert_fp = config.identity.certificate_fingerprint()?;

        let endpoint = AnchorEndpoint::bind(config)?;
        let local_addr = endpoint.local_addr()?;

        let (cmd_tx, cmd_rx) = mpsc::channel(256);
        let (state_tx, state_rx) = watch::channel(Vec::new());
        let (events_tx, _) = broadcast::channel(512);

        // Spawn inbound QUIC accept loop (handles both Normal and Pairing sessions).
        let accept_ep = endpoint.clone();
        let accept_cmd_tx = cmd_tx.clone();
        tokio::spawn(async move {
            while let Some(incoming) = accept_ep.accept().await {
                let remote_addr = incoming.remote_address();
                let tx = accept_cmd_tx.clone();
                tokio::spawn(async move {
                    match incoming.accept().await {
                        Ok(AcceptedSession::Normal(session)) => {
                            let _ = tx.send(ActorCmd::InboundSession { session }).await;
                        }
                        Ok(AcceptedSession::Pairing(session)) => {
                            let _ = tx
                                .send(ActorCmd::InboundPairing {
                                    session,
                                    remote_addr,
                                })
                                .await;
                        }
                        Err(_) => {}
                    }
                });
            }
        });

        let answered = AnsweredCapabilities::default();
        let actor_events_tx = events_tx.clone();
        let actor_cmd_tx = cmd_tx.clone();
        tokio::spawn(run_actor(
            LocalNodeMeta {
                id: local_id,
                display_name: local_display_name,
                device_kind: local_device_kind,
                cert_der: local_cert_der,
                cert_fp: local_cert_fp,
            },
            endpoint,
            cmd_rx,
            actor_cmd_tx,
            state_tx,
            actor_events_tx,
            answered.clone(),
        ));

        Ok(Self {
            local_id,
            local_addr,
            cmd_tx,
            state_rx,
            events_tx,
            answered,
        })
    }

    /// Opens this capability for any peer that asks, before `CapabilityOpenRequested` is
    /// published. The peer may be waiting for the answer before it does anything else,
    /// so it can't depend on a feature that may itself be waiting for the peer.
    pub fn answer_capability(&self, name: &str, major: u32) {
        self.answered.write().unwrap().insert((name.to_string(), major));
    }

    pub fn local_id(&self) -> PeerId {
        self.local_id
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Current peer snapshots (lock-free clone from `watch`).
    pub fn peers(&self) -> Vec<PeerSnapshot> {
        self.state_rx.borrow().clone()
    }

    pub fn peer(&self, id: PeerId) -> Option<PeerSnapshot> {
        self.state_rx.borrow().iter().find(|p| p.id == id).cloned()
    }

    /// Reactive watch receiver for UI / services.
    pub fn watch(&self) -> watch::Receiver<Vec<PeerSnapshot>> {
        self.state_rx.clone()
    }

    /// Subscribe to peer lifecycle, pairing requests, and control events.
    pub fn subscribe(&self) -> broadcast::Receiver<PeerEvent> {
        self.events_tx.subscribe()
    }

    pub async fn add_trusted_peer(&self, peer: TrustedPeer) -> Result<(), PeerError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ActorCmd::AddTrusted(peer, tx))
            .await
            .map_err(|_| PeerError::Closed)?;
        rx.await.map_err(|_| PeerError::Closed)
    }

    pub async fn record_address(
        &self,
        id: PeerId,
        endpoint: PeerEndpoint,
        kind: LinkKind,
    ) -> Result<(), PeerError> {
        self.cmd_tx
            .send(ActorCmd::RecordAddress {
                id,
                display_name: None,
                device_kind: None,
                endpoint,
                kind,
            })
            .await
            .map_err(|_| PeerError::Closed)
    }

    pub async fn record_discovered(
        &self,
        id: PeerId,
        display_name: Option<String>,
        endpoint: PeerEndpoint,
        kind: LinkKind,
    ) -> Result<(), PeerError> {
        self.cmd_tx
            .send(ActorCmd::RecordAddress {
                id,
                display_name,
                device_kind: None,
                endpoint,
                kind,
            })
            .await
            .map_err(|_| PeerError::Closed)
    }

    /// Pair directly with an unknown peer using only its IPv4/IPv6 `SocketAddr`
    /// (e.g. Tailscale IP or manual LAN IP). Once the remote user approves,
    /// pins its certificate, saves it as `Trusted`, and records the address.
    pub async fn pair_address(&self, addr: SocketAddr) -> Result<PeerId, PeerError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ActorCmd::PairAddress { addr, reply: tx })
            .await
            .map_err(|_| PeerError::Closed)?;
        rx.await.map_err(|_| PeerError::Closed)?
    }

    /// Approve or reject a pending inbound `PeerEvent::PairingRequested`.
    pub async fn respond_to_pairing(&self, pairing_id: u64, accept: bool) -> Result<(), PeerError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ActorCmd::RespondToPairing {
                pairing_id,
                accept,
                reply: tx,
            })
            .await
            .map_err(|_| PeerError::Closed)?;
        rx.await.map_err(|_| PeerError::Closed)?
    }

    pub async fn connect(&self, peer: PeerId) -> Result<SessionGen, PeerError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ActorCmd::Connect(peer, tx))
            .await
            .map_err(|_| PeerError::Closed)?;
        rx.await.map_err(|_| PeerError::Closed)?
    }

    pub async fn disconnect(&self, peer: PeerId) -> Result<(), PeerError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ActorCmd::Disconnect(peer, tx))
            .await
            .map_err(|_| PeerError::Closed)?;
        rx.await.map_err(|_| PeerError::Closed)
    }

    pub async fn unpair(&self, peer: PeerId) -> Result<(), PeerError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ActorCmd::Unpair(peer, tx))
            .await
            .map_err(|_| PeerError::Closed)?;
        rx.await.map_err(|_| PeerError::Closed)
    }

    /// Update a trusted peer's native Bluetooth link slot (`TransportSlot::Bluetooth`)
    /// without disturbing any concurrent QUIC session.
    pub async fn set_bluetooth_link(
        &self,
        peer: PeerId,
        mac: [u8; 6],
        connected: bool,
    ) -> Result<bool, PeerError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ActorCmd::SetBluetoothLink {
                peer,
                mac,
                connected,
                reply: tx,
            })
            .await
            .map_err(|_| PeerError::Closed)?;
        rx.await.map_err(|_| PeerError::Closed)
    }

    pub async fn active_session(&self, peer: PeerId) -> Result<Option<(SessionGen, Session)>, PeerError> {
        self.session_for(peer, LinkPreference::Fastest).await
    }

    pub async fn trusted_peers(&self) -> Result<Vec<TrustedPeer>, PeerError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ActorCmd::ListTrusted(tx))
            .await
            .map_err(|_| PeerError::Closed)?;
        rx.await.map_err(|_| PeerError::Closed)
    }

    pub async fn session_for(
        &self,
        peer: PeerId,
        pref: LinkPreference,
    ) -> Result<Option<(SessionGen, Session)>, PeerError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ActorCmd::GetSession {
                peer,
                pref,
                reply: tx,
            })
            .await
            .map_err(|_| PeerError::Closed)?;
        rx.await.map_err(|_| PeerError::Closed)
    }

    /// Ends every connection and waits until the peers have been told.
    pub async fn shutdown(&self) {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(ActorCmd::Shutdown(tx)).await;
        // A request sent just as the actor stops is never answered.
        tokio::select! {
            _ = rx => {}
            () = self.cmd_tx.closed() => {}
        }
    }
}

struct LocalNodeMeta {
    id: PeerId,
    display_name: String,
    device_kind: i32,
    cert_der: Vec<u8>,
    cert_fp: [u8; SHA256_BYTES],
}

async fn run_actor(
    local: LocalNodeMeta,
    endpoint: AnchorEndpoint,
    mut cmd_rx: mpsc::Receiver<ActorCmd>,
    self_tx: mpsc::Sender<ActorCmd>,
    state_tx: watch::Sender<Vec<PeerSnapshot>>,
    events_tx: broadcast::Sender<PeerEvent>,
    answered: AnsweredCapabilities,
) {
    let mut table = PeerTable::new(local.id);
    let mut next_pairing_id = 1u64;
    let mut pending_pairings: HashMap<u64, PendingInboundPairing> = HashMap::new();

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            ActorCmd::AddTrusted(trusted, reply) => {
                table.add_trusted(trusted);
                let _ = state_tx.send(table.snapshots());
                let _ = reply.send(());
            }
            ActorCmd::RecordAddress {
                id,
                display_name,
                device_kind,
                endpoint: peer_ep,
                kind,
            } => {
                table.record_address(id, display_name, device_kind, peer_ep, kind, now_unix_ms());
                let _ = state_tx.send(table.snapshots());
            }
            ActorCmd::PairAddress { addr, reply } => {
                // Spawn pairing handshake so the actor remains responsive while
                // waiting for the remote user to approve or reject.
                let ep = endpoint.clone();
                let local_id = local.id;
                let display_name = local.display_name.clone();
                let device_kind = local.device_kind;
                let local_fp = local.cert_fp;
                let actor_tx = self_tx.clone();
                tokio::spawn(async move {
                    let result = async {
                        let pairing_session = ep
                            .connect_pairing(addr, "anchor.local", None)
                            .await?;
                        let peer_fp = pairing_session
                            .peer_certificate_fingerprint()
                            .ok_or(PeerError::Untrusted)?;
                        let transcript_hash: [u8; SHA256_BYTES] = {
                            let mut h = Sha256::new();
                            h.update(b"anchor/direct-pairing/v2");
                            h.update(addr.to_string().as_bytes());
                            h.update(local_fp);
                            h.update(peer_fp);
                            h.finalize().into()
                        };
                        pairing_session
                            .send_hello(&pairing::Hello {
                                node_id: local_id.0,
                                display_name,
                                device_kind,
                                transcript_hash,
                                invitation_id: Vec::new(),
                            })
                            .await?;
                        match pairing_session.wait_outcome().await? {
                            PairingOutcome::Approved {
                                transcript_hash: returned_hash,
                                approver_certificate_der,
                            } => {
                                if returned_hash != transcript_hash {
                                    pairing_session.close();
                                    return Err(PeerError::Untrusted);
                                }
                                let pinned_fp: [u8; SHA256_BYTES] = if !approver_certificate_der.is_empty() {
                                    let der_fp: [u8; SHA256_BYTES] =
                                        Sha256::digest(&approver_certificate_der).into();
                                    if der_fp != peer_fp {
                                        pairing_session.close();
                                        return Err(PeerError::Untrusted);
                                    }
                                    der_fp
                                } else {
                                    peer_fp
                                };
                                // Derive canonical peer ID from its pinned certificate fingerprint
                                // until SessionHello supplies its self-declared NodeId.
                                let peer_id = PeerId(pinned_fp);
                                pairing_session.close();

                                let (ack_tx, ack_rx) = oneshot::channel();
                                let _ = actor_tx
                                    .send(ActorCmd::AddTrusted(
                                        TrustedPeer {
                                            id: peer_id,
                                            display_name: addr.ip().to_string(),
                                            device_kind: 0,
                                            certificate_fingerprint: pinned_fp,
                                            server_name: "anchor.local".into(),
                                        },
                                        ack_tx,
                                    ))
                                    .await;
                                let _ = ack_rx.await;
                                let _ = actor_tx
                                    .send(ActorCmd::RecordAddress {
                                        id: peer_id,
                                        display_name: None,
                                        device_kind: None,
                                        endpoint: PeerEndpoint::Udp(addr),
                                        kind: LinkKind::Manual,
                                    })
                                    .await;
                                Ok(peer_id)
                            }
                            PairingOutcome::Rejected => {
                                pairing_session.close();
                                Err(PeerError::PairingRejected)
                            }
                        }
                    }
                    .await;
                    let _ = reply.send(result);
                });
            }
            ActorCmd::InboundPairing {
                session,
                remote_addr,
            } => {
                let Some(hello) = session.received_hello().cloned() else {
                    session.close();
                    continue;
                };
                let Some(peer_fp) = session.peer_certificate_fingerprint() else {
                    session.close();
                    continue;
                };
                let pairing_id = next_pairing_id;
                next_pairing_id += 1;
                let info = IncomingPairingInfo {
                    pairing_id,
                    peer_id: PeerId(hello.node_id),
                    display_name: hello.display_name,
                    device_kind: hello.device_kind,
                    certificate_fingerprint: peer_fp,
                    number: pairing::number(&peer_fp, &local.cert_fp),
                    transcript_hash: hello.transcript_hash,
                    remote_addr: Some(remote_addr),
                };
                let closed = session.closed();
                let actor_tx = self_tx.clone();
                tokio::spawn(async move {
                    closed.await;
                    let _ = actor_tx.send(ActorCmd::PairingClosed(pairing_id)).await;
                });
                pending_pairings.insert(
                    pairing_id,
                    PendingInboundPairing {
                        info: info.clone(),
                        session,
                    },
                );
                let _ = events_tx.send(PeerEvent::PairingRequested(info));
            }
            ActorCmd::PairingClosed(pairing_id) => {
                if pending_pairings.remove(&pairing_id).is_some() {
                    let _ = events_tx.send(PeerEvent::PairingWithdrawn { pairing_id });
                }
            }
            ActorCmd::RespondToPairing {
                pairing_id,
                accept,
                reply,
            } => {
                let Some(pending) = pending_pairings.remove(&pairing_id) else {
                    let _ = reply.send(Err(PeerError::UnknownPairingRequest(pairing_id)));
                    continue;
                };
                if accept {
                    table.add_trusted(TrustedPeer {
                        id: pending.info.peer_id,
                        display_name: pending.info.display_name.clone(),
                        device_kind: pending.info.device_kind,
                        certificate_fingerprint: pending.info.certificate_fingerprint,
                        server_name: "anchor.local".into(),
                    });
                    if let Some(addr) = pending.info.remote_addr {
                        table.record_address(
                            pending.info.peer_id,
                            None,
                            None,
                            PeerEndpoint::Udp(addr),
                            LinkKind::Manual,
                            now_unix_ms(),
                        );
                    }
                    let _ = state_tx.send(table.snapshots());
                    let res = pending
                        .session
                        .approve(pending.info.transcript_hash, local.cert_der.clone())
                        .await
                        .map_err(PeerError::Session);
                    // Keep the pairing connection alive briefly so the initiator
                    // finishes reading PairingApprove before QUIC closes.
                    let session = pending.session;
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        session.close();
                    });
                    let _ = reply.send(res);
                } else {
                    let res = pending.session.reject().await.map_err(PeerError::Session);
                    let session = pending.session;
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        session.close();
                    });
                    let _ = reply.send(res);
                }
            }
            ActorCmd::Connect(peer, reply) => {
                if let Some((generation, _)) = table.session_for(peer, LinkPreference::QuicOnly) {
                    let _ = reply.send(Ok(generation));
                    continue;
                }
                let target = match table.quic_dial_targets(peer) {
                    Ok(t) => t,
                    Err(e) => {
                        let _ = reply.send(Err(e));
                        continue;
                    }
                };
                if let Some(entry) = table.peers.get_mut(&peer) {
                    entry.connecting = true;
                }
                let _ = state_tx.send(table.snapshots());

                let (candidates, fp, server_name) = target;
                let mut dialed = Err(PeerError::NoAddress);
                for (addr, kind) in candidates {
                    match tokio::time::timeout(
                        Duration::from_secs(5),
                        endpoint.connect(addr, &server_name, fp),
                    )
                    .await
                    {
                        Ok(Ok(session)) => {
                            dialed = Ok((session, kind));
                            break;
                        }
                        Ok(Err(e)) => dialed = Err(PeerError::Endpoint(e)),
                        Err(_) => dialed = Err(PeerError::NoAddress),
                    }
                }

                match dialed {
                    Ok((session, link)) => {
                        let presented_fp = match session.peer_certificate_fingerprint() {
                            Some(f) => f,
                            None => {
                                session.close(v2::ErrorCode::TrustRejected).await;
                                let _ = reply.send(Err(PeerError::Untrusted));
                                continue;
                            }
                        };
                        let link = session.link_kind().unwrap_or(link);
                        let endpoints = session.peer().endpoints.clone();
                        let (decision, evicted) = table.install_session(
                            peer,
                            presented_fp,
                            DialDirection::Outbound,
                            link,
                            endpoints,
                            Some(session.clone()),
                        );
                        if let Some(old) = evicted {
                            tokio::spawn(async move {
                                old.close(v2::ErrorCode::ConnectionClosing).await;
                            });
                        }
                        match decision {
                            InstallDecision::Installed { generation, .. } => {
                                spawn_session_reader(
                                    peer,
                                    generation,
                                    session,
                                    self_tx.clone(),
                                    events_tx.clone(),
                                    answered.clone(),
                                );
                                let _ = state_tx.send(table.snapshots());
                                let _ = events_tx.send(PeerEvent::Connected {
                                    peer,
                                    generation,
                                    link,
                                });
                                let _ = reply.send(Ok(generation));
                            }
                            InstallDecision::Rejected => {
                                tokio::spawn(async move {
                                    session.close(v2::ErrorCode::ConnectionClosing).await;
                                });
                                if let Some((existing_gen, _)) =
                                    table.session_for(peer, LinkPreference::QuicOnly)
                                {
                                    let _ = reply.send(Ok(existing_gen));
                                } else {
                                    let _ = reply.send(Err(PeerError::Untrusted));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        if let Some(entry) = table.peers.get_mut(&peer) {
                            entry.connecting = false;
                        }
                        let _ = state_tx.send(table.snapshots());
                        let _ = reply.send(Err(e));
                    }
                }
            }
            ActorCmd::InboundSession { session } => {
                let peer = PeerId(session.peer().node_id);
                let Some(presented_fp) = session.peer_certificate_fingerprint() else {
                    session.close(v2::ErrorCode::TrustRejected).await;
                    continue;
                };
                let link = session.link_kind().unwrap_or(LinkKind::LanWifi);
                let endpoints = session.peer().endpoints.clone();
                let (decision, evicted) = table.install_session(
                    peer,
                    presented_fp,
                    DialDirection::Inbound,
                    link,
                    endpoints,
                    Some(session.clone()),
                );
                if let Some(old) = evicted {
                    tokio::spawn(async move {
                        old.close(v2::ErrorCode::ConnectionClosing).await;
                    });
                }
                match decision {
                    InstallDecision::Installed { generation, .. } => {
                        spawn_session_reader(
                            peer,
                            generation,
                            session,
                            self_tx.clone(),
                            events_tx.clone(),
                            answered.clone(),
                        );
                        let _ = state_tx.send(table.snapshots());
                        let _ = events_tx.send(PeerEvent::Connected {
                            peer,
                            generation,
                            link,
                        });
                    }
                    InstallDecision::Rejected => {
                        tokio::spawn(async move {
                            session.close(v2::ErrorCode::TrustRejected).await;
                        });
                    }
                }
            }
            ActorCmd::Disconnect(peer, reply) => {
                if let Some((generation, session)) =
                    table.session_for(peer, LinkPreference::Fastest)
                {
                    table.mark_disconnected(peer, generation);
                    tokio::spawn(async move {
                        session.close(v2::ErrorCode::ConnectionClosing).await;
                    });
                    let _ = state_tx.send(table.snapshots());
                    let _ = events_tx.send(PeerEvent::Disconnected { peer, generation });
                }
                let _ = reply.send(());
            }
            ActorCmd::Unpair(peer, reply) => {
                for (generation, session) in table.revoke(peer) {
                    if let Some(s) = session {
                        tokio::spawn(async move {
                            s.close(v2::ErrorCode::TrustRejected).await;
                        });
                    }
                    let _ = events_tx.send(PeerEvent::Disconnected { peer, generation });
                }
                let _ = state_tx.send(table.snapshots());
                let _ = events_tx.send(PeerEvent::Revoked { peer });
                let _ = reply.send(());
            }
            ActorCmd::GetSession { peer, pref, reply } => {
                let _ = reply.send(table.session_for(peer, pref));
            }
            ActorCmd::ListTrusted(reply) => {
                let _ = reply.send(table.trusted_peers());
            }
            ActorCmd::SessionDisconnected { peer, generation } => {
                if table.mark_disconnected(peer, generation) {
                    if let Some(fp) = table.peers.get(&peer).and_then(|p| p.fingerprint) {
                        endpoint.bump_dial_seq(fp);
                    }
                    let _ = state_tx.send(table.snapshots());
                    let _ = events_tx.send(PeerEvent::Disconnected { peer, generation });
                }
            }
            ActorCmd::SetBluetoothLink {
                peer,
                mac,
                connected,
                reply,
            } => {
                let changed = if let Some((generation, is_connected)) =
                    table.set_bluetooth_link(peer, mac, connected, now_unix_ms())
                {
                    let _ = state_tx.send(table.snapshots());
                    if is_connected {
                        let _ = events_tx.send(PeerEvent::Connected {
                            peer,
                            generation,
                            link: LinkKind::Bluetooth,
                        });
                    } else {
                        let _ = events_tx.send(PeerEvent::Disconnected { peer, generation });
                    }
                    true
                } else {
                    false
                };
                let _ = reply.send(changed);
            }
            ActorCmd::Shutdown(reply) => {
                endpoint.close();
                let _ = tokio::time::timeout(Duration::from_millis(500), endpoint.wait_idle()).await;
                let _ = reply.send(());
                break;
            }
        }
    }
}

fn spawn_session_reader(
    peer: PeerId,
    generation: SessionGen,
    session: Session,
    actor_tx: mpsc::Sender<ActorCmd>,
    events_tx: broadcast::Sender<PeerEvent>,
    answered: AnsweredCapabilities,
) {
    tokio::spawn(async move {
        loop {
            match session.next_event().await {
                Ok(SessionEvent::SessionClosed { .. }) | Err(_) => {
                    let _ = actor_tx
                        .send(ActorCmd::SessionDisconnected { peer, generation })
                        .await;
                    break;
                }
                Ok(event) => {
                    if !answer(&session, &event, &answered).await {
                        continue;
                    }
                    let _ = events_tx.send(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event,
                    });
                }
            }
        }
    });
}

/// Returns whether to publish the event.
async fn answer(session: &Session, event: &SessionEvent, answered: &AnsweredCapabilities) -> bool {
    let SessionEvent::CapabilityOpenRequested {
        request_id,
        capability_session_id,
        endpoint_id,
        capability_name,
        capability_major,
    } = event
    else {
        return true;
    };
    if !answered.read().unwrap().contains(&(capability_name.clone(), *capability_major)) {
        return true;
    }
    let opened = session
        .accept_capability_open(
            *request_id,
            *capability_session_id,
            endpoint_id,
            capability_name,
            *capability_major,
        )
        .await;
    if let Err(error) = &opened {
        let _ = session
            .reject_request(*request_id, v2::ErrorCode::CapabilityUnavailable, error.to_string())
            .await;
    }
    opened.is_ok()
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(byte: u8) -> PeerId {
        PeerId([byte; NODE_ID_BYTES])
    }

    fn trusted(byte: u8, fp: u8) -> TrustedPeer {
        TrustedPeer {
            id: peer(byte),
            display_name: format!("Peer-{byte:02x}"),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint: [fp; SHA256_BYTES],
            server_name: "anchor.local".into(),
        }
    }

    #[test]
    fn simultaneous_dial_tie_breaker_is_antisymmetric() {
        let a = peer(0x11);
        let b = peer(0x22);
        assert_eq!(simultaneous_dial_winner(a, b), DialDirection::Outbound);
        assert_eq!(simultaneous_dial_winner(b, a), DialDirection::Inbound);

        let mut table_a = PeerTable::new(a);
        table_a.add_trusted(trusted(0x22, 0xBB));
        let (d1, _) = table_a.install_session_with_epoch(
            b,
            [0xBB; 32],
            DialDirection::Outbound,
            LinkKind::LanWifi,
            vec![],
            None,
            1,
            1,
        );
        assert_eq!(
            d1,
            InstallDecision::Installed {
                generation: SessionGen(1),
                replaced: None
            }
        );
        let (d2, _) = table_a.install_session_with_epoch(
            b,
            [0xBB; 32],
            DialDirection::Inbound,
            LinkKind::LanWifi,
            vec![],
            None,
            1,
            1,
        );
        assert_eq!(d2, InstallDecision::Rejected);

        let mut table_b = PeerTable::new(b);
        table_b.add_trusted(trusted(0x11, 0xAA));
        let (d3, _) = table_b.install_session_with_epoch(
            a,
            [0xAA; 32],
            DialDirection::Outbound,
            LinkKind::LanWifi,
            vec![],
            None,
            2,
            1,
        );
        assert_eq!(
            d3,
            InstallDecision::Installed {
                generation: SessionGen(1),
                replaced: None
            }
        );
        let (d4, _) = table_b.install_session_with_epoch(
            a,
            [0xAA; 32],
            DialDirection::Inbound,
            LinkKind::LanWifi,
            vec![],
            None,
            2,
            1,
        );
        assert_eq!(
            d4,
            InstallDecision::Installed {
                generation: SessionGen(2),
                replaced: Some(SessionGen(1))
            }
        );
    }

    #[test]
    fn concurrent_quic_and_bluetooth_links_route_by_preference() {
        let mut table = PeerTable::new(peer(0x01));
        let p = peer(0x02);
        table.add_trusted(trusted(0x02, 0xBB));

        let (InstallDecision::Installed { generation: q_gen, .. }, _) = table.install_session(
            p,
            [0xBB; 32],
            DialDirection::Outbound,
            LinkKind::LanWifi,
            vec![],
            None,
        ) else {
            panic!("expected QUIC install");
        };
        let (InstallDecision::Installed { generation: bt_gen, .. }, _) = table.install_session(
            p,
            [0xBB; 32],
            DialDirection::Outbound,
            LinkKind::Bluetooth,
            vec![],
            None,
        ) else {
            panic!("expected BT install");
        };

        // Both links are active concurrently for the same PeerId.
        let snap = table.snapshot(p).unwrap();
        assert_eq!(snap.active_links, vec![LinkKind::LanWifi, LinkKind::Bluetooth]);

        assert_eq!(table.select_link(p, LinkPreference::Fastest), Some((q_gen, LinkKind::LanWifi)));
        assert_eq!(table.select_link(p, LinkPreference::QuicOnly), Some((q_gen, LinkKind::LanWifi)));
        assert_eq!(
            table.select_link(p, LinkPreference::PreferBluetooth),
            Some((bt_gen, LinkKind::Bluetooth))
        );
        assert_eq!(
            table.select_link(p, LinkPreference::BluetoothOnly),
            Some((bt_gen, LinkKind::Bluetooth))
        );

        // Revoking the peer evicts BOTH links at once.
        let evicted = table.revoke(p);
        assert_eq!(evicted.len(), 2);
        assert!(table.snapshot(p).unwrap().active_links.is_empty());
    }

    #[test]
    fn stale_disconnect_generation_cannot_close_replacement_session() {
        let a = peer(0x11);
        let b = peer(0x22);
        let mut table = PeerTable::new(a);
        table.add_trusted(trusted(0x22, 0xBB));

        let (InstallDecision::Installed { generation: gen1, .. }, _) = table.install_session(
            b,
            [0xBB; 32],
            DialDirection::Outbound,
            LinkKind::LanWifi,
            vec![],
            None,
        ) else {
            panic!("expected install");
        };
        let (InstallDecision::Installed { generation: gen2, .. }, _) = table.install_session(
            b,
            [0xBB; 32],
            DialDirection::Outbound,
            LinkKind::UsbTether,
            vec![],
            None,
        ) else {
            panic!("expected replace");
        };
        assert!(gen2 > gen1);

        assert!(!table.mark_disconnected(b, gen1));
        assert!(matches!(
            table.snapshot(b).unwrap().connection,
            PeerConnectionState::Connected {
                generation,
                active_link: LinkKind::UsbTether
            } if generation == gen2
        ));
        assert!(table.mark_disconnected(b, gen2));
    }

    #[test]
    fn candidate_addresses_merge_and_prefer_usb_over_wifi_over_bluetooth() {
        let mut table = PeerTable::new(peer(0x01));
        let p = peer(0x02);
        table.record_address(
            p,
            Some("Phone".into()),
            Some(2),
            PeerEndpoint::BluetoothRfcomm {
                mac: [1, 2, 3, 4, 5, 6],
                channel: 4,
            },
            LinkKind::Bluetooth,
            100,
        );
        table.record_address(
            p,
            None,
            None,
            PeerEndpoint::Udp("192.168.1.50:5027".parse().unwrap()),
            LinkKind::LanWifi,
            100,
        );
        table.record_address(
            p,
            None,
            None,
            PeerEndpoint::Udp("10.0.0.2:5027".parse().unwrap()),
            LinkKind::UsbTether,
            90,
        );

        let snap = table.snapshot(p).unwrap();
        assert_eq!(snap.addresses.len(), 3);
        assert_eq!(snap.addresses[0].kind, LinkKind::UsbTether);
        assert_eq!(snap.addresses[1].kind, LinkKind::LanWifi);
        assert_eq!(snap.addresses[2].kind, LinkKind::Bluetooth);
    }

    #[test]
    fn revocation_blocks_sessions_and_discovery_cannot_retrust() {
        let mut table = PeerTable::new(peer(0x01));
        let p = peer(0x02);
        table.add_trusted(trusted(0x02, 0xBB));
        table.install_session(
            p,
            [0xBB; 32],
            DialDirection::Inbound,
            LinkKind::LanWifi,
            vec![],
            None,
        );

        assert!(!table.revoke(p).is_empty());
        assert_eq!(table.snapshot(p).unwrap().trust, TrustState::Revoked);

        table.record_address(
            p,
            Some("Spoof".into()),
            Some(2),
            PeerEndpoint::Udp("192.168.1.99:5027".parse().unwrap()),
            LinkKind::LanWifi,
            500,
        );
        assert_eq!(table.snapshot(p).unwrap().trust, TrustState::Revoked);

        let (decision, _) = table.install_session(
            p,
            [0xBB; 32],
            DialDirection::Inbound,
            LinkKind::LanWifi,
            vec![],
            None,
        );
        assert_eq!(decision, InstallDecision::Rejected);
    }
}
