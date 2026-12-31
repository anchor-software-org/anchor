//! Symmetric Anchor v2 session lifecycle over a Quinn connection.
//!
//! `Session` owns the authenticated `ANCR 2.0` control stream, capability
//! negotiation, in-band `StreamHeader` data streams, and bounded datagram
//! flows. Both the dialing peer (`Initiator`, odd IDs) and accepting peer
//! (`Responder`, even IDs) use the exact same `Session` API.

use std::{
    net::SocketAddr,
    sync::{
        Arc, OnceLock, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

fn process_incarnation() -> u64 {
    static INCARNATION: OnceLock<u64> = OnceLock::new();
    *INCARNATION.get_or_init(|| {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        let mut h = RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        let v = h.finish();
        if v == 0 { 1 } else { v }
    })
}

/// The `dial_seq` sent to each peer, by its certificate fingerprint.
///
/// It must only change when the link to that same peer drops. If another peer's
/// disconnect changed it during a simultaneous dial, each side could keep a
/// different connection and close the other's, leaving none.
#[derive(Clone, Debug, Default)]
pub(crate) struct DialSeqs(Arc<std::sync::Mutex<FxHashMap<[u8; SHA256_BYTES], u64>>>);

impl DialSeqs {
    pub(crate) fn current(&self, peer: Option<[u8; SHA256_BYTES]>) -> u64 {
        let seqs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        peer.and_then(|fp| seqs.get(&fp).copied()).unwrap_or(1)
    }

    pub(crate) fn bump(&self, peer: [u8; SHA256_BYTES]) {
        let mut seqs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *seqs.entry(peer).or_insert(1) += 1;
    }
}

use bytes::{Buf, Bytes, BytesMut};
use prost::Message;
use rustc_hash::FxHashMap;
use rustls::pki_types::CertificateDer;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::{Mutex, watch};

use crate::{
    CONTROL_MAGIC, LinkKind, MAX_CONTROL_RECORD_BYTES, MAX_STREAM_HEADER_BYTES, NODE_ID_BYTES,
    PROTOCOL_MAJOR, PROTOCOL_MINOR, ProtocolViolation, SHA256_BYTES, decode_stream_header,
    encode_stream_header, pairing, quinn_transport, v2, validate_control_envelope,
};

const FIRST_RECORD_HEADER_BYTES: usize = CONTROL_MAGIC.len() + 2;

/// Default maximum unacknowledged datagram backlog admitted into Quinn's send
/// queue before `send_datagram` rejects with `DatagramSendError::QueueFull`.
const DEFAULT_MAX_DATAGRAM_BACKLOG_BYTES: usize = 512 * 1024;
const MAX_DEMUX_FLOWS: usize = 64;
const FLOW_QUEUE_CAPACITY: usize = 256;

struct FlowQueue {
    tx: tokio::sync::mpsc::Sender<Bytes>,
    rx: Arc<Mutex<tokio::sync::mpsc::Receiver<Bytes>>>,
}

impl FlowQueue {
    fn new() -> Self {
        let (tx, rx) = tokio::sync::mpsc::channel(FLOW_QUEUE_CAPACITY);
        Self {
            tx,
            rx: Arc::new(Mutex::new(rx)),
        }
    }
}

struct DatagramDemux {
    started: AtomicBool,
    closed: AtomicBool,
    flows: std::sync::Mutex<FxHashMap<u64, FlowQueue>>,
}

impl DatagramDemux {
    fn new() -> Self {
        Self {
            started: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            flows: std::sync::Mutex::new(FxHashMap::default()),
        }
    }

    fn ensure_started(self: &Arc<Self>, connection: &quinn::Connection) {
        if self
            .started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let conn = connection.clone();
            let demux = Arc::clone(self);
            tokio::spawn(async move {
                while let Ok(bytes) = conn.read_datagram().await {
                    if let Some(flow_id) = crate::video_frame::datagram_flow_id(&bytes) {
                        let tx = {
                            let mut map = demux.flows.lock().unwrap();
                            if let Some(entry) = map.get(&flow_id) {
                                Some(entry.tx.clone())
                            } else if map.len() < MAX_DEMUX_FLOWS {
                                let entry = map.entry(flow_id).or_insert_with(FlowQueue::new);
                                Some(entry.tx.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(tx) = tx {
                            // Non-blocking send: a lagging flow drops its own excess
                            // datagrams instead of stalling other concurrent flows.
                            let _ = tx.try_send(bytes);
                        }
                    }
                }
                demux.closed.store(true, Ordering::Release);
                if let Ok(mut map) = demux.flows.lock() {
                    map.clear();
                }
            });
        }
    }

    fn unregister_flow(&self, flow_id: u64) {
        if let Ok(mut map) = self.flows.lock() {
            map.remove(&flow_id);
        }
    }
}

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("QUIC connection failed: {0}")]
    Connection(#[from] quinn::ConnectionError),
    #[error("QUIC connect failed: {0}")]
    Connect(#[from] quinn::ConnectError),
    #[error("QUIC stream read failed: {0}")]
    Read(#[from] quinn::ReadError),
    #[error("QUIC stream ended before a complete record was available: {0}")]
    ReadExact(#[from] quinn::ReadExactError),
    #[error("control framing I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("QUIC stream write failed: {0}")]
    Write(#[from] quinn::WriteError),
    #[error("QUIC stream closed before its send side could finish: {0}")]
    ClosedStream(#[from] quinn::ClosedStream),
    #[error("protocol validation failed: {0}")]
    Protocol(#[from] ProtocolViolation),
    #[error("control record is not valid in this session phase: {0}")]
    UnexpectedRecord(&'static str),
    #[error("peer does not advertise capability {name}@{major}")]
    CapabilityUnavailable { name: String, major: u32 },
    #[error("peer refused to open {name}@{major}")]
    CapabilityRefused { name: String, major: u32 },
    #[error("timed out opening {name}@{major}")]
    CapabilityTimedOut { name: String, major: u32 },
    #[error("capability session {0} is not open")]
    CapabilityNotOpen(u64),
    #[error("payload type URL {type_url} is not allowed on capability session {session_id}")]
    TypeUrlNotAllowed { session_id: u64, type_url: String },
    #[error("control stream ended")]
    ControlStreamEnded,
    #[error("datagram flow ended")]
    DatagramFlowEnded,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DatagramSendError {
    #[error("peer does not support QUIC datagrams")]
    UnsupportedByPeer,
    #[error("datagram exceeds maximum transmission unit ({max_bytes} bytes)")]
    TooLarge { max_bytes: usize },
    #[error("datagram send queue is full (bounded backlog reached)")]
    QueueFull,
    #[error("QUIC connection is closed")]
    ConnectionClosed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DatagramTransportStats {
    pub max_datagram_size: Option<usize>,
    pub queued_bytes: usize,
}

/// Local identity and endpoint advertisements sent in `SessionHello`.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionIdentity {
    pub node_id: [u8; NODE_ID_BYTES],
    pub display_name: String,
    pub device_kind: i32,
    pub endpoints: Vec<v2::EndpointAdvertisement>,
}

impl SessionIdentity {
    fn hello(&self, dial_seq: u64) -> v2::ControlEnvelope {
        v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(v2::control_envelope::Body::SessionHello(v2::SessionHello {
                protocol_version: Some(v2::ProtocolVersion {
                    major: u32::from(PROTOCOL_MAJOR),
                    minor: u32::from(PROTOCOL_MINOR),
                }),
                node_id: Some(v2::NodeId {
                    value: self.node_id.to_vec(),
                }),
                display: Some(v2::PeerDisplayInfo {
                    display_name: self.display_name.clone(),
                    device_kind: self.device_kind,
                }),
                endpoints: self.endpoints.clone(),
                incarnation: process_incarnation(),
                dial_seq,
            })),
        }
    }
}

/// The authenticated peer's advertised identity and capability catalog.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionPeer {
    pub node_id: [u8; NODE_ID_BYTES],
    pub display_name: String,
    pub device_kind: i32,
    pub endpoints: Vec<v2::EndpointAdvertisement>,
    pub incarnation: u64,
    pub dial_seq: u64,
}

impl SessionPeer {
    /// Returns the advertised capability if this peer offers `(name, major)`.
    pub fn find_capability(
        &self,
        endpoint_id: Option<&str>,
        name: &str,
        major: u32,
    ) -> Option<(&str, &v2::CapabilityAdvertisement)> {
        for ep in &self.endpoints {
            if let Some(wanted) = endpoint_id
                && ep.endpoint_id != wanted
            {
                continue;
            }
            for cap in &ep.capabilities {
                if cap.name == name && cap.major == major {
                    return Some((ep.endpoint_id.as_str(), cap));
                }
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionRole {
    /// Dialer: allocates odd IDs (1, 3, 5, ...).
    Initiator,
    /// Listener: allocates even IDs (2, 4, 6, ...).
    Responder,
}

impl SessionRole {
    fn first_id(self) -> u64 {
        match self {
            SessionRole::Initiator => 1,
            SessionRole::Responder => 2,
        }
    }
}

/// Events surfaced from the authenticated control stream.
/// Application policy must explicitly approve `CapabilityOpenRequested`; the
/// SDK never grants capability access merely because a peer is authenticated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    CapabilityOpenRequested {
        request_id: u64,
        capability_session_id: u64,
        endpoint_id: String,
        capability_name: String,
        capability_major: u32,
    },
    CapabilityOpened {
        response_to: u64,
        capability_session_id: u64,
    },
    CapabilityClosed {
        capability_session_id: u64,
        reason: i32,
    },
    CapabilityRecord {
        capability_session_id: u64,
        type_url: String,
        payload: Vec<u8>,
    },
    DatagramFlowOpenRequested {
        request_id: u64,
        capability_session_id: u64,
        flow_id: u64,
        payload_type_url: String,
    },
    DatagramFlowOpened {
        response_to: u64,
        flow_id: u64,
    },
    DatagramFlowClosed {
        flow_id: u64,
    },
    Ping {
        request_id: u64,
        nonce: u64,
    },
    Pong {
        response_to: u64,
        nonce: u64,
    },
    ProtocolError {
        response_to: u64,
        code: i32,
        message: String,
    },
    SessionClosed {
        reason: i32,
    },
}

/// Result of accepting and classifying an incoming QUIC connection.
pub enum AcceptedSession {
    Normal(Session),
    Pairing(PairingSession),
}

/// Reliable bidirectional data stream opened with an in-band `StreamHeader`.
pub struct ReliableStream {
    pub send: ReliableSendStream,
    pub recv: ReliableRecvStream,
}

impl ReliableStream {
    /// Returns the underlying QUIC bidirectional stream ID (`FileContentStart.quic_stream_id`).
    pub fn stream_id(&self) -> u64 {
        u64::from(self.send.inner.id())
    }
}

pub struct ReliableSendStream {
    inner: quinn::SendStream,
}

impl ReliableSendStream {
    pub async fn write_all(&mut self, bytes: &[u8]) -> Result<(), SessionError> {
        self.inner.write_all(bytes).await?;
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), SessionError> {
        self.inner.finish()?;
        Ok(())
    }

    pub fn reset(&mut self, code: u32) {
        let _ = self.inner.reset(code.into());
    }
}

pub struct ReliableRecvStream {
    inner: quinn::RecvStream,
}

impl ReliableRecvStream {
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>, SessionError> {
        Ok(self.inner.read(buf).await?)
    }

    pub async fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), SessionError> {
        self.inner.read_exact(buf).await?;
        Ok(())
    }

    pub async fn read_to_end(&mut self, size_limit: usize) -> Result<Vec<u8>, SessionError> {
        self.inner
            .read_to_end(size_limit)
            .await
            .map_err(|err| match err {
                quinn::ReadToEndError::Read(r) => SessionError::Read(r),
                quinn::ReadToEndError::TooLong => {
                    SessionError::Protocol(ProtocolViolation::ControlRecordTooLarge)
                }
            })
    }

    pub fn stop(&mut self, code: u32) {
        let _ = self.inner.stop(code.into());
    }
}

/// An incoming data QUIC stream whose in-band `StreamHeader` has been decoded
/// and validated against the session's open capabilities.
pub struct AcceptedStream {
    pub capability_session_id: u64,
    pub payload_type_url: String,
    pub stream: ReliableStream,
}

type CapabilityKey = (String, u32);

struct OpenCapability {
    key: CapabilityKey,
    allowed_type_urls: Vec<String>,
}

const CAPABILITY_OPEN_TIMEOUT: Duration = Duration::from_secs(3);
/// How long after connecting a peer may still open a capability that it doesn't advertise.
/// The Android app advertises none and opens them all itself.
const PEER_OPENS_WITHIN: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum Channel {
    Asked { request_id: u64 },
    Open(u64),
    Refused,
}

/// Held by the caller whose request is out. Once it stops waiting, another may ask.
struct Asking<'a> {
    session: &'a Session,
    key: CapabilityKey,
    request_id: u64,
}

impl<'a> Asking<'a> {
    /// Returns nothing if someone else asked or opened it meanwhile.
    fn start(session: &'a Session, key: &CapabilityKey) -> Option<Self> {
        let request_id = session.alloc_request_id();
        let started = session.channels.send_if_modified(|channels| {
            let free = matches!(channels.get(key), None | Some(Channel::Refused));
            if free {
                channels.insert(key.clone(), Channel::Asked { request_id });
            }
            free
        });
        started.then(|| Self { session, key: key.clone(), request_id })
    }
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.session.channels.send_if_modified(|channels| {
            let waiting = matches!(channels.get(&self.key), Some(Channel::Asked { request_id }) if *request_id == self.request_id);
            if waiting {
                channels.remove(&self.key);
            }
            waiting
        });
    }
}

struct BufferedControlSend {
    stream: quinn::SendStream,
    scratch: Vec<u8>,
}

impl BufferedControlSend {
    fn new(stream: quinn::SendStream) -> Self {
        Self {
            stream,
            scratch: Vec::with_capacity(512),
        }
    }

    async fn write_record(&mut self, envelope: &v2::ControlEnvelope) -> Result<(), SessionError> {
        encode_control_record_into(envelope, &mut self.scratch)?;
        self.stream.write_all(&self.scratch).await?;
        Ok(())
    }
}

/// Pure, testable incremental decoder for length-delimited `ControlEnvelope`s.
pub struct ControlRecordBuffer {
    buf: BytesMut,
}

impl ControlRecordBuffer {
    pub fn new() -> Self {
        Self {
            buf: BytesMut::with_capacity(4096),
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Attempts to decode the next complete length-delimited `ControlEnvelope`
    /// without allocating an intermediate payload `Vec`.
    pub fn try_pop(&mut self) -> Result<Option<v2::ControlEnvelope>, ProtocolViolation> {
        let mut value = 0u64;
        for (index, &b) in self.buf.iter().take(10).enumerate() {
            let length_bytes = index + 1;
            if index == 9 && b > 1 {
                return Err(ProtocolViolation::ControlRecordTooLarge);
            }
            value |= u64::from(b & 0x7f) << (index * 7);
            if b & 0x80 == 0 {
                let len =
                    usize::try_from(value).map_err(|_| ProtocolViolation::ControlRecordTooLarge)?;
                if len > MAX_CONTROL_RECORD_BYTES {
                    return Err(ProtocolViolation::ControlRecordTooLarge);
                }
                let total = length_bytes
                    .checked_add(len)
                    .ok_or(ProtocolViolation::ControlRecordTooLarge)?;
                if self.buf.len() < total {
                    return Ok(None);
                }
                let envelope = v2::ControlEnvelope::decode(&self.buf[length_bytes..total])
                    .map_err(|_| ProtocolViolation::MalformedControlRecord)?;
                self.buf.advance(total);
                validate_control_envelope(&envelope)?;
                return Ok(Some(envelope));
            }
        }
        if self.buf.len() >= 10 {
            return Err(ProtocolViolation::ControlRecordTooLarge);
        }
        Ok(None)
    }
}

impl Default for ControlRecordBuffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Encodes one length-delimited `ControlEnvelope` into a reusable scratch buffer,
/// clearing it first so no trailing bytes from prior larger records ever leak.
pub fn encode_control_record_into(
    envelope: &v2::ControlEnvelope,
    scratch: &mut Vec<u8>,
) -> Result<(), ProtocolViolation> {
    validate_control_envelope(envelope)?;
    let len = envelope.encoded_len();
    if len > MAX_CONTROL_RECORD_BYTES {
        return Err(ProtocolViolation::ControlRecordTooLarge);
    }
    scratch.clear();
    scratch.reserve(10 + len);
    envelope
        .encode_length_delimited(scratch)
        .map_err(|_| ProtocolViolation::MalformedControlRecord)?;
    Ok(())
}

struct BufferedControlRecv {
    stream: quinn::RecvStream,
    buffer: ControlRecordBuffer,
    chunk: [u8; 4096],
}

impl BufferedControlRecv {
    fn new(stream: quinn::RecvStream) -> Self {
        Self {
            stream,
            buffer: ControlRecordBuffer::new(),
            chunk: [0u8; 4096],
        }
    }

    async fn read_record(&mut self) -> Result<v2::ControlEnvelope, SessionError> {
        loop {
            if let Some(env) = self.buffer.try_pop()? {
                return Ok(env);
            }
            match self.stream.read(&mut self.chunk).await? {
                Some(n) if n > 0 => self.buffer.push(&self.chunk[..n]),
                _ => return Err(SessionError::ControlStreamEnded),
            }
        }
    }
}

/// An authenticated, handshake-complete Anchor v2 session.
///
/// Cheap to clone: internal handles are synchronized per direction so control
/// reads, control writes, in-band stream accepts, and datagram I/O can run
/// concurrently without blocking one another.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuicLinkStats {
    pub rtt_us: u64,
    pub cwnd_bytes: u64,
    pub lost_packets: u64,
    pub sent_packets: u64,
    pub congestion_events: u64,
    pub udp_tx_bytes: u64,
    pub udp_tx_datagrams: u64,
}

#[derive(Clone)]
pub struct Session {
    connection: quinn::Connection,
    control_send: Arc<Mutex<BufferedControlSend>>,
    control_recv: Arc<Mutex<BufferedControlRecv>>,
    local_identity: Arc<SessionIdentity>,
    peer: Arc<SessionPeer>,
    next_request_id: Arc<AtomicU64>,
    next_capability_id: Arc<AtomicU64>,
    next_flow_id: Arc<AtomicU64>,
    open_capabilities: Arc<RwLock<FxHashMap<u64, OpenCapability>>>,
    channels: Arc<watch::Sender<FxHashMap<CapabilityKey, Channel>>>,
    connected_at: tokio::time::Instant,
    datagram_demux: Arc<DatagramDemux>,
    max_datagram_backlog_bytes: usize,
}

impl Session {
    /// Complete the outbound `SessionHello` / `SessionReady` handshake on an
    /// already-connected QUIC connection.
    pub(crate) async fn connect_on(
        connection: quinn::Connection,
        local_identity: SessionIdentity,
        dial_seqs: &DialSeqs,
    ) -> Result<Self, SessionError> {
        let (mut send, mut recv) = connection.open_bi().await?;
        let dial_seq = dial_seqs.current(peer_fingerprint(&connection));
        write_first_control_record(&mut send, &local_identity.hello(dial_seq)).await?;

        let peer_hello_env = read_first_control_record(&mut recv).await?;
        let peer = match peer_hello_env.body {
            Some(v2::control_envelope::Body::SessionHello(hello)) => parse_session_hello(hello)?,
            _ => return Err(SessionError::UnexpectedRecord("expected SessionHello")),
        };

        write_control_record(&mut send, &session_ready_envelope()).await?;
        let peer_ready = read_control_record(&mut recv).await?;
        match peer_ready.body {
            Some(v2::control_envelope::Body::SessionReady(ready)) => {
                validate_protocol_version(ready.protocol_version.as_ref())?;
            }
            _ => return Err(SessionError::UnexpectedRecord("expected SessionReady")),
        }

        Ok(Self::new(
            connection,
            send,
            recv,
            local_identity,
            peer,
            SessionRole::Initiator,
        ))
    }

    /// Accept an incoming QUIC connection and classify whether the peer opened
    /// a normal session (`SessionHello`) or a pairing session (`PairingHello`).
    pub(crate) async fn accept_classified(
        incoming: quinn::Incoming,
        local_identity: SessionIdentity,
        dial_seqs: &DialSeqs,
    ) -> Result<AcceptedSession, SessionError> {
        let connection = incoming.await?;
        let (mut send, mut recv) = connection.accept_bi().await?;
        let first = read_first_control_record(&mut recv).await?;

        match first.body {
            Some(v2::control_envelope::Body::SessionHello(hello)) => {
                let peer = parse_session_hello(hello)?;
                let dial_seq = dial_seqs.current(peer_fingerprint(&connection));
                write_first_control_record(&mut send, &local_identity.hello(dial_seq)).await?;
                let peer_ready = read_control_record(&mut recv).await?;
                match peer_ready.body {
                    Some(v2::control_envelope::Body::SessionReady(ready)) => {
                        validate_protocol_version(ready.protocol_version.as_ref())?;
                    }
                    _ => return Err(SessionError::UnexpectedRecord("expected SessionReady")),
                }
                write_control_record(&mut send, &session_ready_envelope()).await?;
                Ok(AcceptedSession::Normal(Self::new(
                    connection,
                    send,
                    recv,
                    local_identity,
                    peer,
                    SessionRole::Responder,
                )))
            }
            Some(v2::control_envelope::Body::PairingHello(hello)) => {
                let validated = pairing::Hello::from_wire(&hello)?;
                Ok(AcceptedSession::Pairing(PairingSession {
                    connection,
                    send: Mutex::new(send),
                    recv: Mutex::new(recv),
                    first_record_written: Mutex::new(false),
                    received_hello: Some(validated),
                }))
            }
            _ => Err(SessionError::UnexpectedRecord(
                "expected SessionHello or PairingHello",
            )),
        }
    }

    fn new(
        connection: quinn::Connection,
        send: quinn::SendStream,
        recv: quinn::RecvStream,
        local_identity: SessionIdentity,
        peer: SessionPeer,
        role: SessionRole,
    ) -> Self {
        let first_id = role.first_id();
        Self {
            connection,
            control_send: Arc::new(Mutex::new(BufferedControlSend::new(send))),
            control_recv: Arc::new(Mutex::new(BufferedControlRecv::new(recv))),
            local_identity: Arc::new(local_identity),
            peer: Arc::new(peer),
            next_request_id: Arc::new(AtomicU64::new(first_id)),
            next_capability_id: Arc::new(AtomicU64::new(first_id)),
            next_flow_id: Arc::new(AtomicU64::new(first_id)),
            open_capabilities: Arc::new(RwLock::new(FxHashMap::default())),
            channels: Arc::new(watch::Sender::new(FxHashMap::default())),
            connected_at: tokio::time::Instant::now(),
            datagram_demux: Arc::new(DatagramDemux::new()),
            max_datagram_backlog_bytes: DEFAULT_MAX_DATAGRAM_BACKLOG_BYTES,
        }
    }

    pub fn peer(&self) -> &SessionPeer {
        &self.peer
    }

    pub fn remote_address(&self) -> SocketAddr {
        self.connection.remote_address()
    }

    /// The kind of link this connection arrived on, if it can be told.
    pub(crate) fn link_kind(&self) -> Option<LinkKind> {
        crate::link::link_kind(self.connection.local_ip()?)
    }

    /// Snapshot of live QUIC transport metrics from `quinn::Connection::stats()`.
    pub fn quic_stats(&self) -> QuicLinkStats {
        let s = self.connection.stats();
        QuicLinkStats {
            rtt_us: self.connection.rtt().as_micros() as u64,
            cwnd_bytes: s.path.cwnd,
            lost_packets: s.path.lost_packets,
            sent_packets: s.path.sent_packets,
            congestion_events: s.path.congestion_events,
            udp_tx_bytes: s.udp_tx.bytes,
            udp_tx_datagrams: s.udp_tx.datagrams,
        }
    }

    pub fn peer_certificate_der(&self) -> Option<Vec<u8>> {
        extract_peer_cert_der(&self.connection)
    }

    pub fn peer_certificate_fingerprint(&self) -> Option<[u8; SHA256_BYTES]> {
        peer_fingerprint(&self.connection)
    }

    fn alloc_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(2, Ordering::Relaxed)
    }

    fn alloc_capability_id(&self) -> u64 {
        self.next_capability_id.fetch_add(2, Ordering::Relaxed)
    }

    fn alloc_flow_id(&self) -> u64 {
        self.next_flow_id.fetch_add(2, Ordering::Relaxed)
    }

    async fn send_control(&self, envelope: v2::ControlEnvelope) -> Result<(), SessionError> {
        let mut send = self.control_send.lock().await;
        send.write_record(&envelope).await
    }

    /// The session ID to use for a capability, whichever side opened it.
    ///
    /// Asks the peer to open it if nobody has yet, and returns as soon as either side's
    /// request is answered. If the peer doesn't advertise it, waits for the peer to open it
    /// while the connection is new, and fails at once after that. Also fails if the peer
    /// refuses, doesn't answer in time or disconnects. Calling it again after that, or after
    /// cancelling, asks again.
    /// Needs [`Self::next_event`] to be read meanwhile, as [`crate::PeersHandle`] does.
    pub async fn open_capability(&self, name: &str, major: u32) -> Result<u64, SessionError> {
        let advertised = self.peer.find_capability(None, name, major).is_some();
        let deadline = if advertised {
            tokio::time::Instant::now() + CAPABILITY_OPEN_TIMEOUT
        } else {
            self.connected_at + PEER_OPENS_WITHIN
        };
        let opened = self.wait_for_channel((name.to_string(), major));
        tokio::time::timeout_at(deadline, opened).await.unwrap_or_else(|_| {
            let name = name.to_string();
            Err(if advertised {
                SessionError::CapabilityTimedOut { name, major }
            } else {
                SessionError::CapabilityUnavailable { name, major }
            })
        })
    }

    async fn wait_for_channel(&self, key: CapabilityKey) -> Result<u64, SessionError> {
        let mut channels = self.channels.subscribe();
        let mut asking = None;
        let mut may_ask_after_refusal = true;
        loop {
            let channel = channels.borrow_and_update().get(&key).copied();
            match channel {
                Some(Channel::Open(id)) => return Ok(id),
                Some(Channel::Refused) if !may_ask_after_refusal => {
                    return Err(SessionError::CapabilityRefused { name: key.0, major: key.1 });
                }
                Some(Channel::Asked { .. }) => {}
                None | Some(Channel::Refused) => {
                    if let Some((endpoint_id, capability)) =
                        self.peer.find_capability(None, &key.0, key.1)
                        && let Some(asked) = Asking::start(self, &key)
                    {
                        let request_id = asked.request_id;
                        asking = Some(asked);
                        let id = self.alloc_capability_id();
                        self.send_capability_open(request_id, id, endpoint_id, capability).await?;
                    }
                }
            }
            may_ask_after_refusal = false;
            tokio::select! {
                _ = channels.changed() => {}
                closed = self.connection.closed() => {
                    drop(asking);
                    return Err(closed.into());
                }
            }
        }
    }

    /// Request opening a capability advertised by the peer.
    /// Returns `(request_id, capability_session_id)`. Wait for
    /// `SessionEvent::CapabilityOpened` before sending records or streams.
    pub async fn request_capability_open(
        &self,
        endpoint_id: &str,
        capability_name: &str,
        capability_major: u32,
    ) -> Result<(u64, u64), SessionError> {
        let (_, cap) = self
            .peer
            .find_capability(Some(endpoint_id), capability_name, capability_major)
            .ok_or_else(|| SessionError::CapabilityUnavailable {
                name: capability_name.to_string(),
                major: capability_major,
            })?;
        let (request_id, id) = (self.alloc_request_id(), self.alloc_capability_id());
        self.send_capability_open(request_id, id, endpoint_id, cap).await?;
        Ok((request_id, id))
    }

    async fn send_capability_open(
        &self,
        request_id: u64,
        capability_session_id: u64,
        endpoint_id: &str,
        capability: &v2::CapabilityAdvertisement,
    ) -> Result<(), SessionError> {
        self.open_capabilities.write().unwrap().insert(
            capability_session_id,
            OpenCapability {
                key: (capability.name.clone(), capability.major),
                allowed_type_urls: capability.record_type_urls.clone(),
            },
        );
        self.send_control(v2::ControlEnvelope {
            request_id,
            response_to: 0,
            body: Some(v2::control_envelope::Body::CapabilityOpen(
                v2::CapabilityOpen {
                    capability_session_id,
                    endpoint_id: endpoint_id.to_string(),
                    capability_name: capability.name.clone(),
                    capability_major: capability.major,
                },
            )),
        })
        .await
    }

    /// Keeps the first channel that opens, so both directions use the same one.
    fn channel_opened(&self, id: u64) {
        let key = self.open_capabilities.read().unwrap().get(&id).map(|cap| cap.key.clone());
        let Some(key) = key else { return };
        self.channels.send_if_modified(|channels| {
            let first = !matches!(channels.get(&key), Some(Channel::Open(_)));
            if first {
                channels.insert(key, Channel::Open(id));
            }
            first
        });
    }

    fn channel_closed(&self, id: u64) {
        self.open_capabilities.write().unwrap().remove(&id);
        self.channels.send_if_modified(|channels| {
            let before = channels.len();
            channels.retain(|_, channel| !matches!(channel, Channel::Open(open) if *open == id));
            channels.len() != before
        });
    }

    fn channel_refused(&self, request: u64) {
        self.channels.send_if_modified(|channels| {
            let asked = channels
                .values_mut()
                .find(|c| matches!(c, Channel::Asked { request_id } if *request_id == request));
            asked.map(|channel| *channel = Channel::Refused).is_some()
        });
    }

    /// Approve an incoming `CapabilityOpenRequested` event and register its
    /// advertised type URLs so incoming records and in-band streams are
    /// validated against them.
    pub async fn accept_capability_open(
        &self,
        request_id: u64,
        capability_session_id: u64,
        endpoint_id: &str,
        capability_name: &str,
        capability_major: u32,
    ) -> Result<(), SessionError> {
        let allowed_type_urls = self
            .local_identity
            .endpoints
            .iter()
            .find(|ep| ep.endpoint_id == endpoint_id)
            .and_then(|ep| {
                ep.capabilities
                    .iter()
                    .find(|cap| cap.name == capability_name && cap.major == capability_major)
            })
            .map(|cap| cap.record_type_urls.clone())
            .ok_or_else(|| SessionError::CapabilityUnavailable {
                name: capability_name.to_string(),
                major: capability_major,
            })?;

        self.open_capabilities.write().unwrap().insert(
            capability_session_id,
            OpenCapability {
                key: (capability_name.to_string(), capability_major),
                allowed_type_urls,
            },
        );

        self.send_control(v2::ControlEnvelope {
            request_id: 0,
            response_to: request_id,
            body: Some(v2::control_envelope::Body::CapabilityOpened(
                v2::CapabilityOpened {
                    capability_session_id,
                },
            )),
        })
        .await?;
        self.channel_opened(capability_session_id);
        Ok(())
    }

    /// Reject an incoming `CapabilityOpenRequested` with a protocol error code.
    pub async fn reject_request(
        &self,
        request_id: u64,
        code: v2::ErrorCode,
        message: impl Into<String>,
    ) -> Result<(), SessionError> {
        self.send_control(v2::ControlEnvelope {
            request_id: 0,
            response_to: request_id,
            body: Some(v2::control_envelope::Body::ProtocolError(
                v2::ProtocolError {
                    code: code as i32,
                    message: message.into(),
                },
            )),
        })
        .await
    }

    pub async fn close_capability(
        &self,
        capability_session_id: u64,
        reason: v2::ErrorCode,
    ) -> Result<(), SessionError> {
        self.channel_closed(capability_session_id);
        self.send_control(v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(v2::control_envelope::Body::CapabilityClose(
                v2::CapabilityClose {
                    capability_session_id,
                    reason: reason as i32,
                },
            )),
        })
        .await
    }

    /// Send a typed protobuf record on the control stream for an open
    /// capability session.
    pub async fn send_record(
        &self,
        capability_session_id: u64,
        type_url: impl Into<String>,
        payload: Vec<u8>,
    ) -> Result<(), SessionError> {
        let type_url = type_url.into();
        self.validate_capability_type_url(capability_session_id, &type_url)?;
        self.send_control(v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(v2::control_envelope::Body::CapabilityRecord(
                v2::CapabilityRecord {
                    capability_session_id,
                    type_url,
                    payload,
                },
            )),
        })
        .await
    }

    /// Open a reliable bidirectional data stream with an in-band
    /// `StreamHeader` (0 extra RTT, no control-stream round-trip).
    pub async fn open_stream(
        &self,
        capability_session_id: u64,
        payload_type_url: impl Into<String>,
    ) -> Result<ReliableStream, SessionError> {
        let payload_type_url = payload_type_url.into();
        self.validate_capability_type_url(capability_session_id, &payload_type_url)?;

        let header = v2::StreamHeader {
            capability_session_id,
            payload_type_url,
        };
        let header_bytes = encode_stream_header(&header)?;

        let (mut send, recv) = self.connection.open_bi().await?;
        send.write_all(&header_bytes).await?;
        Ok(ReliableStream {
            send: ReliableSendStream { inner: send },
            recv: ReliableRecvStream { inner: recv },
        })
    }

    /// Accept the next incoming data QUIC bidirectional stream and validate its
    /// in-band `StreamHeader` against currently open capabilities.
    ///
    /// Invalid or unauthorized headers immediately reset the stream with
    /// `ERROR_CODE_PROTOCOL_VIOLATION` so malformed peers cannot consume
    /// application resources.
    pub async fn accept_stream(&self) -> Result<AcceptedStream, SessionError> {
        let (mut send, mut recv) = self.connection.accept_bi().await?;
        let header = match read_stream_header(&mut recv).await {
            Ok(header) => header,
            Err(err) => {
                let code = (v2::ErrorCode::ProtocolViolation as u32).into();
                let _ = send.reset(code);
                let _ = recv.stop(code);
                return Err(err);
            }
        };

        if let Err(err) =
            self.validate_capability_type_url(header.capability_session_id, &header.payload_type_url)
        {
            let code = (v2::ErrorCode::ProtocolViolation as u32).into();
            let _ = send.reset(code);
            let _ = recv.stop(code);
            return Err(err);
        }

        Ok(AcceptedStream {
            capability_session_id: header.capability_session_id,
            payload_type_url: header.payload_type_url,
            stream: ReliableStream {
                send: ReliableSendStream { inner: send },
                recv: ReliableRecvStream { inner: recv },
            },
        })
    }

    pub async fn request_datagram_flow_open(
        &self,
        capability_session_id: u64,
        payload_type_url: impl Into<String>,
    ) -> Result<(u64, u64), SessionError> {
        let payload_type_url = payload_type_url.into();
        self.validate_capability_type_url(capability_session_id, &payload_type_url)?;
        let request_id = self.alloc_request_id();
        let flow_id = self.alloc_flow_id();
        self.send_control(v2::ControlEnvelope {
            request_id,
            response_to: 0,
            body: Some(v2::control_envelope::Body::DatagramFlowOpen(
                v2::DatagramFlowOpen {
                    capability_session_id,
                    flow_id,
                    payload_type_url,
                },
            )),
        })
        .await?;
        Ok((request_id, flow_id))
    }

    pub async fn accept_datagram_flow_open(
        &self,
        request_id: u64,
        flow_id: u64,
    ) -> Result<(), SessionError> {
        self.send_control(v2::ControlEnvelope {
            request_id: 0,
            response_to: request_id,
            body: Some(v2::control_envelope::Body::DatagramFlowOpened(
                v2::DatagramFlowOpened { flow_id },
            )),
        })
        .await
    }

    pub async fn close_datagram_flow(&self, flow_id: u64) -> Result<(), SessionError> {
        self.datagram_demux.unregister_flow(flow_id);
        self.send_control(v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(v2::control_envelope::Body::DatagramFlowClose(
                v2::DatagramFlowClose { flow_id },
            )),
        })
        .await
    }

    pub fn datagram_stats(&self) -> DatagramTransportStats {
        DatagramTransportStats {
            max_datagram_size: self.connection.max_datagram_size(),
            queued_bytes: quinn_transport::DATAGRAM_SEND_BUFFER_BYTES
                .saturating_sub(self.connection.datagram_send_buffer_space()),
        }
    }

    pub fn send_datagram(&self, payload: Bytes) -> Result<(), DatagramSendError> {
        let Some(max_bytes) = self.connection.max_datagram_size() else {
            return Err(DatagramSendError::UnsupportedByPeer);
        };
        if payload.len() > max_bytes {
            return Err(DatagramSendError::TooLarge { max_bytes });
        }
        let stats = self.datagram_stats();
        if stats.queued_bytes.saturating_add(payload.len()) > self.max_datagram_backlog_bytes {
            return Err(DatagramSendError::QueueFull);
        }
        self.connection
            .send_datagram(payload)
            .map_err(|err| match err {
                quinn::SendDatagramError::UnsupportedByPeer => {
                    DatagramSendError::UnsupportedByPeer
                }
                quinn::SendDatagramError::TooLarge => DatagramSendError::TooLarge { max_bytes },
                quinn::SendDatagramError::Disabled => DatagramSendError::UnsupportedByPeer,
                quinn::SendDatagramError::ConnectionLost(_) => DatagramSendError::ConnectionClosed,
            })
    }

    /// Send a batch of datagrams (e.g. one fragmented video frame), checking
    /// MTU and bounded backlog once for the whole batch to cut per-packet overhead.
    pub fn send_datagrams(&self, packets: &[Bytes]) -> Result<(), DatagramSendError> {
        let Some(max_bytes) = self.connection.max_datagram_size() else {
            return Err(DatagramSendError::UnsupportedByPeer);
        };
        let mut total_bytes = 0usize;
        for p in packets {
            if p.len() > max_bytes {
                return Err(DatagramSendError::TooLarge { max_bytes });
            }
            total_bytes = total_bytes.saturating_add(p.len());
        }
        let queued = quinn_transport::DATAGRAM_SEND_BUFFER_BYTES
            .saturating_sub(self.connection.datagram_send_buffer_space());
        if queued.saturating_add(total_bytes) > self.max_datagram_backlog_bytes {
            return Err(DatagramSendError::QueueFull);
        }
        for p in packets {
            self.connection
                .send_datagram(p.clone())
                .map_err(|err| match err {
                    quinn::SendDatagramError::UnsupportedByPeer => {
                        DatagramSendError::UnsupportedByPeer
                    }
                    quinn::SendDatagramError::TooLarge => {
                        DatagramSendError::TooLarge { max_bytes }
                    }
                    quinn::SendDatagramError::Disabled => DatagramSendError::UnsupportedByPeer,
                    quinn::SendDatagramError::ConnectionLost(_) => {
                        DatagramSendError::ConnectionClosed
                    }
                })?;
        }
        Ok(())
    }

    pub async fn recv_datagram(&self) -> Result<Bytes, SessionError> {
        self.connection
            .read_datagram()
            .await
            .map_err(|_| SessionError::DatagramFlowEnded)
    }

    /// Receive the next ANFR datagram routed to `flow_id`.
    ///
    /// Backed by a single `connection.read_datagram()` reader task so multiple
    /// concurrent datagram flows (e.g. camera + bidirectional audio) never
    /// steal each other's packets.
    pub async fn recv_datagram_for_flow(&self, flow_id: u64) -> Result<Bytes, SessionError> {
        self.datagram_demux.ensure_started(&self.connection);
        let rx = {
            let mut map = self.datagram_demux.flows.lock().unwrap();
            if self.datagram_demux.closed.load(Ordering::Acquire) {
                return Err(SessionError::DatagramFlowEnded);
            }
            Arc::clone(&map.entry(flow_id).or_insert_with(FlowQueue::new).rx)
        };
        let mut guard = rx.lock().await;
        guard.recv().await.ok_or(SessionError::DatagramFlowEnded)
    }

    pub async fn ping(&self, nonce: u64) -> Result<u64, SessionError> {
        let request_id = self.alloc_request_id();
        self.send_control(v2::ControlEnvelope {
            request_id,
            response_to: 0,
            body: Some(v2::control_envelope::Body::Ping(v2::Ping { nonce })),
        })
        .await?;
        Ok(request_id)
    }

    pub async fn pong(&self, request_id: u64, nonce: u64) -> Result<(), SessionError> {
        self.send_control(v2::ControlEnvelope {
            request_id: 0,
            response_to: request_id,
            body: Some(v2::control_envelope::Body::Pong(v2::Pong { nonce })),
        })
        .await
    }

    /// Read the next control event from the peer.
    pub async fn next_event(&self) -> Result<SessionEvent, SessionError> {
        let mut recv = self.control_recv.lock().await;
        let env = recv.read_record().await?;
        drop(recv);

        match env.body {
            Some(v2::control_envelope::Body::CapabilityOpen(open)) => {
                Ok(SessionEvent::CapabilityOpenRequested {
                    request_id: env.request_id,
                    capability_session_id: open.capability_session_id,
                    endpoint_id: open.endpoint_id,
                    capability_name: open.capability_name,
                    capability_major: open.capability_major,
                })
            }
            Some(v2::control_envelope::Body::CapabilityOpened(opened)) => {
                self.channel_opened(opened.capability_session_id);
                Ok(SessionEvent::CapabilityOpened {
                    response_to: env.response_to,
                    capability_session_id: opened.capability_session_id,
                })
            }
            Some(v2::control_envelope::Body::CapabilityClose(close)) => {
                self.channel_closed(close.capability_session_id);
                Ok(SessionEvent::CapabilityClosed {
                    capability_session_id: close.capability_session_id,
                    reason: close.reason,
                })
            }
            Some(v2::control_envelope::Body::CapabilityRecord(record)) => {
                self.validate_capability_type_url(record.capability_session_id, &record.type_url)?;
                Ok(SessionEvent::CapabilityRecord {
                    capability_session_id: record.capability_session_id,
                    type_url: record.type_url,
                    payload: record.payload,
                })
            }
            Some(v2::control_envelope::Body::DatagramFlowOpen(open)) => {
                self.validate_capability_type_url(
                    open.capability_session_id,
                    &open.payload_type_url,
                )?;
                Ok(SessionEvent::DatagramFlowOpenRequested {
                    request_id: env.request_id,
                    capability_session_id: open.capability_session_id,
                    flow_id: open.flow_id,
                    payload_type_url: open.payload_type_url,
                })
            }
            Some(v2::control_envelope::Body::DatagramFlowOpened(opened)) => {
                Ok(SessionEvent::DatagramFlowOpened {
                    response_to: env.response_to,
                    flow_id: opened.flow_id,
                })
            }
            Some(v2::control_envelope::Body::DatagramFlowClose(close)) => {
                self.datagram_demux.unregister_flow(close.flow_id);
                Ok(SessionEvent::DatagramFlowClosed {
                    flow_id: close.flow_id,
                })
            }
            Some(v2::control_envelope::Body::Ping(ping)) => Ok(SessionEvent::Ping {
                request_id: env.request_id,
                nonce: ping.nonce,
            }),
            Some(v2::control_envelope::Body::Pong(pong)) => Ok(SessionEvent::Pong {
                response_to: env.response_to,
                nonce: pong.nonce,
            }),
            Some(v2::control_envelope::Body::ProtocolError(err)) => {
                self.channel_refused(env.response_to);
                Ok(SessionEvent::ProtocolError {
                    response_to: env.response_to,
                    code: err.code,
                    message: err.message,
                })
            }
            Some(v2::control_envelope::Body::SessionClose(close)) => {
                Ok(SessionEvent::SessionClosed {
                    reason: close.reason,
                })
            }
            _ => Err(SessionError::UnexpectedRecord(
                "unexpected control message in active session",
            )),
        }
    }

    pub async fn close(&self, reason: v2::ErrorCode) {
        let _ = self
            .send_control(v2::ControlEnvelope {
                request_id: 0,
                response_to: 0,
                body: Some(v2::control_envelope::Body::SessionClose(v2::SessionClose {
                    reason: reason as i32,
                })),
            })
            .await;
        self.connection.close((reason as u32).into(), b"closed");
    }

    fn validate_capability_type_url(
        &self,
        session_id: u64,
        type_url: &str,
    ) -> Result<(), SessionError> {
        let guard = self.open_capabilities.read().unwrap();
        let cap = guard
            .get(&session_id)
            .ok_or(SessionError::CapabilityNotOpen(session_id))?;
        if cap.allowed_type_urls.iter().any(|u| u == type_url) {
            Ok(())
        } else {
            Err(SessionError::TypeUrlNotAllowed {
                session_id,
                type_url: type_url.to_string(),
            })
        }
    }
}

/// A pairing-only QUIC session. Cannot open capabilities, streams, or datagrams.
pub struct PairingSession {
    connection: quinn::Connection,
    send: Mutex<quinn::SendStream>,
    recv: Mutex<quinn::RecvStream>,
    first_record_written: Mutex<bool>,
    received_hello: Option<pairing::Hello>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingOutcome {
    Approved {
        transcript_hash: [u8; SHA256_BYTES],
        approver_certificate_der: Vec<u8>,
    },
    Rejected,
}

impl PairingSession {
    pub(crate) async fn connect_on(connection: quinn::Connection) -> Result<Self, SessionError> {
        let (send, recv) = connection.open_bi().await?;
        Ok(Self {
            connection,
            send: Mutex::new(send),
            recv: Mutex::new(recv),
            first_record_written: Mutex::new(false),
            received_hello: None,
        })
    }

    pub fn received_hello(&self) -> Option<&pairing::Hello> {
        self.received_hello.as_ref()
    }

    pub fn peer_certificate_der(&self) -> Option<Vec<u8>> {
        extract_peer_cert_der(&self.connection)
    }

    pub fn peer_certificate_fingerprint(&self) -> Option<[u8; SHA256_BYTES]> {
        peer_fingerprint(&self.connection)
    }

    async fn write_record(&self, env: &v2::ControlEnvelope) -> Result<(), SessionError> {
        let mut written = self.first_record_written.lock().await;
        let mut send = self.send.lock().await;
        if !*written {
            write_first_control_record(&mut send, env).await?;
            *written = true;
        } else {
            write_control_record(&mut send, env).await?;
        }
        Ok(())
    }

    pub async fn send_hello(&self, hello: &pairing::Hello) -> Result<(), SessionError> {
        self.write_record(&v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(v2::control_envelope::Body::PairingHello(hello.to_wire())),
        })
        .await
    }

    pub async fn approve(
        &self,
        transcript_hash: [u8; SHA256_BYTES],
        approver_certificate_der: Vec<u8>,
    ) -> Result<(), SessionError> {
        self.write_record(&v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(v2::control_envelope::Body::PairingApprove(
                v2::PairingApprove {
                    transcript_hash: transcript_hash.to_vec(),
                    approver_certificate_der,
                },
            )),
        })
        .await
    }

    pub async fn reject(&self) -> Result<(), SessionError> {
        self.write_record(&v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(v2::control_envelope::Body::PairingReject(
                v2::PairingReject {},
            )),
        })
        .await
    }

    pub async fn wait_outcome(&self) -> Result<PairingOutcome, SessionError> {
        let mut recv = self.recv.lock().await;
        let env = if self.received_hello.is_some() {
            read_control_record(&mut recv).await?
        } else {
            read_first_control_record(&mut recv).await?
        };
        match env.body {
            Some(v2::control_envelope::Body::PairingApprove(approve)) => {
                let hash: [u8; SHA256_BYTES] = approve
                    .transcript_hash
                    .as_slice()
                    .try_into()
                    .map_err(|_| {
                        SessionError::Protocol(ProtocolViolation::InvalidLength {
                            field: "transcript_hash",
                            expected: SHA256_BYTES,
                            actual: approve.transcript_hash.len(),
                        })
                    })?;
                Ok(PairingOutcome::Approved {
                    transcript_hash: hash,
                    approver_certificate_der: approve.approver_certificate_der,
                })
            }
            Some(v2::control_envelope::Body::PairingReject(_)) => Ok(PairingOutcome::Rejected),
            _ => Err(SessionError::UnexpectedRecord(
                "expected PairingApprove or PairingReject",
            )),
        }
    }

    pub fn close(&self) {
        self.connection.close(0u32.into(), b"pairing finished");
    }

    /// Finishes when either device ends the connection.
    pub(crate) fn closed(&self) -> impl Future<Output = ()> + use<> {
        let connection = self.connection.clone();
        async move {
            connection.closed().await;
        }
    }
}

// ── Wire helpers ────────────────────────────────────────────────────────────

fn session_ready_envelope() -> v2::ControlEnvelope {
    v2::ControlEnvelope {
        request_id: 0,
        response_to: 0,
        body: Some(v2::control_envelope::Body::SessionReady(v2::SessionReady {
            protocol_version: Some(v2::ProtocolVersion {
                major: u32::from(PROTOCOL_MAJOR),
                minor: u32::from(PROTOCOL_MINOR),
            }),
        })),
    }
}

fn validate_protocol_version(
    version: Option<&v2::ProtocolVersion>,
) -> Result<(), ProtocolViolation> {
    let v = version.ok_or(ProtocolViolation::UnsupportedMajor(0))?;
    if v.major != u32::from(PROTOCOL_MAJOR) {
        return Err(ProtocolViolation::UnsupportedMajor(v.major));
    }
    if v.minor > u32::from(PROTOCOL_MINOR) {
        return Err(ProtocolViolation::UnsupportedMinor(v.minor));
    }
    Ok(())
}

fn parse_session_hello(hello: v2::SessionHello) -> Result<SessionPeer, SessionError> {
    validate_protocol_version(hello.protocol_version.as_ref())?;
    let node_id_msg = hello
        .node_id
        .ok_or(ProtocolViolation::InvalidLength {
            field: "node_id",
            expected: NODE_ID_BYTES,
            actual: 0,
        })?;
    let node_id: [u8; NODE_ID_BYTES] =
        node_id_msg
            .value
            .as_slice()
            .try_into()
            .map_err(|_| ProtocolViolation::InvalidLength {
                field: "node_id",
                expected: NODE_ID_BYTES,
                actual: node_id_msg.value.len(),
            })?;
    let display = hello.display.unwrap_or_default();
    Ok(SessionPeer {
        node_id,
        display_name: display.display_name,
        device_kind: display.device_kind,
        endpoints: hello.endpoints,
        incarnation: hello.incarnation,
        dial_seq: hello.dial_seq,
    })
}

fn extract_peer_cert_der(connection: &quinn::Connection) -> Option<Vec<u8>> {
    let identity = connection.peer_identity()?;
    let certs = identity.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    certs.first().map(|cert| cert.as_ref().to_vec())
}

fn peer_fingerprint(connection: &quinn::Connection) -> Option<[u8; SHA256_BYTES]> {
    extract_peer_cert_der(connection).map(|der| Sha256::digest(&der).into())
}

async fn write_first_control_record(
    send: &mut quinn::SendStream,
    envelope: &v2::ControlEnvelope,
) -> Result<(), SessionError> {
    let bytes = crate::encode_first_control_record(envelope)?;
    send.write_all(&bytes).await?;
    Ok(())
}

async fn write_control_record(
    send: &mut quinn::SendStream,
    envelope: &v2::ControlEnvelope,
) -> Result<(), SessionError> {
    validate_control_envelope(envelope)?;
    let len = envelope.encoded_len();
    if len > MAX_CONTROL_RECORD_BYTES {
        return Err(SessionError::Protocol(
            ProtocolViolation::ControlRecordTooLarge,
        ));
    }
    let mut buf = Vec::with_capacity(10 + len);
    envelope
        .encode_length_delimited(&mut buf)
        .map_err(|_| SessionError::Protocol(ProtocolViolation::MalformedControlRecord))?;
    send.write_all(&buf).await?;
    Ok(())
}

async fn read_first_control_record(
    recv: &mut quinn::RecvStream,
) -> Result<v2::ControlEnvelope, SessionError> {
    let mut header = [0u8; FIRST_RECORD_HEADER_BYTES];
    recv.read_exact(&mut header).await.map_err(|err| match err {
        quinn::ReadExactError::FinishedEarly(_) => SessionError::ControlStreamEnded,
        other => SessionError::ReadExact(other),
    })?;
    if header[..CONTROL_MAGIC.len()] != CONTROL_MAGIC {
        return Err(SessionError::Protocol(
            ProtocolViolation::InvalidControlMagic,
        ));
    }
    let major = header[CONTROL_MAGIC.len()];
    let minor = header[CONTROL_MAGIC.len() + 1];
    if major != PROTOCOL_MAJOR || minor > PROTOCOL_MINOR {
        return Err(SessionError::Protocol(
            ProtocolViolation::UnsupportedControlVersion { major, minor },
        ));
    }
    read_control_record(recv).await
}

async fn read_control_record(
    recv: &mut quinn::RecvStream,
) -> Result<v2::ControlEnvelope, SessionError> {
    let length = read_varint_from_stream(recv, MAX_CONTROL_RECORD_BYTES).await?;
    let mut payload = vec![0u8; length];
    recv.read_exact(&mut payload).await?;
    let envelope = v2::ControlEnvelope::decode(payload.as_slice())
        .map_err(|_| SessionError::Protocol(ProtocolViolation::MalformedControlRecord))?;
    validate_control_envelope(&envelope)?;
    Ok(envelope)
}

async fn read_stream_header(
    recv: &mut quinn::RecvStream,
) -> Result<v2::StreamHeader, SessionError> {
    let mut raw = Vec::with_capacity(128);
    // Read varint length prefix first, enforcing MAX_STREAM_HEADER_BYTES before allocation.
    let mut value = 0u64;
    for index in 0..10 {
        let mut byte = [0u8; 1];
        recv.read_exact(&mut byte).await?;
        let b = byte[0];
        raw.push(b);
        if index == 9 && b > 1 {
            return Err(SessionError::Protocol(
                ProtocolViolation::StreamHeaderTooLarge,
            ));
        }
        value |= u64::from(b & 0x7f) << (index * 7);
        if b & 0x80 == 0 {
            let len = usize::try_from(value)
                .map_err(|_| SessionError::Protocol(ProtocolViolation::StreamHeaderTooLarge))?;
            if len > MAX_STREAM_HEADER_BYTES {
                return Err(SessionError::Protocol(
                    ProtocolViolation::StreamHeaderTooLarge,
                ));
            }
            let prefix_len = raw.len();
            raw.resize(prefix_len + len, 0);
            recv.read_exact(&mut raw[prefix_len..]).await?;
            let (header, _) = decode_stream_header(&raw)?;
            return Ok(header);
        }
    }
    Err(SessionError::Protocol(
        ProtocolViolation::StreamHeaderTooLarge,
    ))
}

async fn read_varint_from_stream(
    recv: &mut quinn::RecvStream,
    max_bytes: usize,
) -> Result<usize, SessionError> {
    let mut value = 0u64;
    for index in 0..10 {
        let mut byte = [0u8; 1];
        recv.read_exact(&mut byte).await.map_err(|err| match err {
            quinn::ReadExactError::FinishedEarly(_) => SessionError::ControlStreamEnded,
            other => SessionError::ReadExact(other),
        })?;
        let b = byte[0];
        if index == 9 && b > 1 {
            return Err(SessionError::Protocol(
                ProtocolViolation::ControlRecordTooLarge,
            ));
        }
        value |= u64::from(b & 0x7f) << (index * 7);
        if b & 0x80 == 0 {
            let len = usize::try_from(value)
                .map_err(|_| SessionError::Protocol(ProtocolViolation::ControlRecordTooLarge))?;
            if len > max_bytes {
                return Err(SessionError::Protocol(
                    ProtocolViolation::ControlRecordTooLarge,
                ));
            }
            return Ok(len);
        }
    }
    Err(SessionError::Protocol(
        ProtocolViolation::ControlRecordTooLarge,
    ))
}
