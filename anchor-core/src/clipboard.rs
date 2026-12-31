//! `ClipboardHandle`: explicit loop-free clipboard sends with `OperationId`
//! deduplication AND real over-the-wire `anchor/2` `org.anchor.clipboard@1`
//! protobuf record dispatch. Receiving a clipboard item from a peer applies it
//! locally once and NEVER triggers forwarding to other peers.

use std::collections::{HashSet, VecDeque};

use anchor_sdk::{
    LinkPreference, PeerEvent, PeerId, PeersHandle, SessionEvent, clipboard,
};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::outbox::{Channel, Outbox, OutboxError};
use crate::types::{IdGen, OperationId, OperationState};

const MAX_HISTORY: usize = 64;
const MAX_SEEN_OPS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardItem {
    pub hash: String,
    pub text: String,
    pub png: Option<bytes::Bytes>,
    pub source: Option<PeerId>,
    pub operation_id: OperationId,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardState {
    pub history: Vec<ClipboardItem>,
    pub last_applied_text: Option<String>,
    pub last_applied_png: Option<bytes::Bytes>,
    pub last_applied_png_hash: Option<[u8; 32]>,
    pub outbound_sent_count: u64,
    /// Whether the latest local copy reached any device.
    pub last_copy_sent: bool,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ClipboardError {
    #[error("no target peers selected")]
    NoTargets,
    #[error("history item {0} not found")]
    NotFound(String),
    #[error("invalid PNG clipboard payload: {0}")]
    InvalidPng(String),
    #[error("clipboard PNG payload too large ({size} bytes, max {max} bytes)")]
    PayloadTooLarge { size: usize, max: usize },
    #[error("clipboard service shut down")]
    Closed,
}

impl From<clipboard::PngValidationError> for ClipboardError {
    fn from(err: clipboard::PngValidationError) -> Self {
        match err {
            clipboard::PngValidationError::InvalidMagic => {
                ClipboardError::InvalidPng(err.to_string())
            }
            clipboard::PngValidationError::PayloadTooLarge { size, max } => {
                ClipboardError::PayloadTooLarge { size, max }
            }
        }
    }
}

enum Cmd {
    SendText {
        text: String,
        targets: Vec<PeerId>,
        reply: SendReply,
    },
    SendPng {
        png: Vec<u8>,
        targets: Vec<PeerId>,
        reply: SendReply,
    },
    ReceiveFromPeer {
        source: PeerId,
        op_id: OperationId,
        text: String,
        reply: Option<oneshot::Sender<bool>>,
    },
    ReceivePngFromPeer {
        source: PeerId,
        op_id: OperationId,
        png: Vec<u8>,
        reply: Option<oneshot::Sender<bool>>,
    },
    WireEvent {
        peer: PeerId,
        event: SessionEvent,
    },
    ClearHistory,
    /// A copy reached a device.
    Sent(OperationId),
    SendsEnded {
        op_id: OperationId,
        results: Vec<(PeerId, OperationState)>,
        reply: SendReply,
    },
}

type SendReply = oneshot::Sender<Result<(OperationId, Vec<(PeerId, OperationState)>), ClipboardError>>;

/// Cheap-to-clone actor handle for loop-free clipboard sharing (`LinkPreference::Fastest`).
#[derive(Clone)]
pub struct ClipboardHandle {
    cmd_tx: mpsc::Sender<Cmd>,
    state_rx: watch::Receiver<ClipboardState>,
}

impl ClipboardHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel(256);
        let (state_tx, state_rx) = watch::channel(ClipboardState::default());

        peers.answer_capability(clipboard::CAPABILITY_NAME, clipboard::CAPABILITY_MAJOR);
        let mut peer_events = peers.subscribe();
        let ev_tx = cmd_tx.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event,
                        ..
                    }) => {
                        let _ = ev_tx
                            .send(Cmd::WireEvent {
                                peer,
                                event,
                            })
                            .await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        tokio::spawn(run_clipboard_actor(peers, cmd_rx, cmd_tx.clone(), state_tx));
        Self { cmd_tx, state_rx }
    }

    pub fn state(&self) -> ClipboardState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<ClipboardState> {
        self.state_rx.clone()
    }

    /// Explicitly send `text` over `anchor/2` QUIC to the chosen `targets`.
    /// Returns an `OperationId` and per-target delivery states.
    pub async fn send_text(
        &self,
        text: impl Into<String>,
        targets: &[PeerId],
    ) -> Result<(OperationId, Vec<(PeerId, OperationState)>), ClipboardError> {
        if targets.is_empty() {
            return Err(ClipboardError::NoTargets);
        }
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::SendText {
                text: text.into(),
                targets: targets.to_vec(),
                reply: tx,
            })
            .await
            .map_err(|_| ClipboardError::Closed)?;
        rx.await.map_err(|_| ClipboardError::Closed)?
    }

    /// Explicitly send a PNG image over `anchor/2` QUIC to the chosen `targets`.
    /// Validates PNG magic bytes and enforces the 64 MiB payload cap.
    pub async fn send_png(
        &self,
        png: Vec<u8>,
        targets: &[PeerId],
    ) -> Result<(OperationId, Vec<(PeerId, OperationState)>), ClipboardError> {
        clipboard::validate_png(&png)?;
        if targets.is_empty() {
            return Err(ClipboardError::NoTargets);
        }
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::SendPng {
                png,
                targets: targets.to_vec(),
                reply: tx,
            })
            .await
            .map_err(|_| ClipboardError::Closed)?;
        rx.await.map_err(|_| ClipboardError::Closed)?
    }

    /// Apply a clipboard value received from `source`.
    /// Returns `true` if applied, or `false` if suppressed as a duplicate `OperationId`.
    /// By invariant, receiving from a peer NEVER triggers outbound rebroadcasts.
    pub async fn receive_from_peer(
        &self,
        source: PeerId,
        op_id: OperationId,
        text: impl Into<String>,
    ) -> Result<bool, ClipboardError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::ReceiveFromPeer {
                source,
                op_id,
                text: text.into(),
                reply: Some(tx),
            })
            .await
            .map_err(|_| ClipboardError::Closed)?;
        rx.await.map_err(|_| ClipboardError::Closed)
    }

    /// Apply a PNG clipboard payload received from `source`.
    /// Validates PNG magic bytes and enforces the 64 MiB payload cap.
    /// Returns `Ok(true)` if applied, or `Ok(false)` if suppressed as a duplicate `OperationId`.
    /// By invariant, receiving from a peer NEVER triggers outbound rebroadcasts.
    pub async fn receive_png_from_peer(
        &self,
        source: PeerId,
        op_id: OperationId,
        png: Vec<u8>,
    ) -> Result<bool, ClipboardError> {
        clipboard::validate_png(&png)?;
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::ReceivePngFromPeer {
                source,
                op_id,
                png,
                reply: Some(tx),
            })
            .await
            .map_err(|_| ClipboardError::Closed)?;
        rx.await.map_err(|_| ClipboardError::Closed)
    }

    /// Handle a local OS clipboard change: suppresses echoes of text recently
    /// applied from a remote peer or already sent, and sends fresh local copies
    /// to `targets`. Returns whether it was sent to any of them.
    pub async fn on_local_copy(
        &self,
        text: impl Into<String>,
        targets: &[PeerId],
    ) -> Result<bool, ClipboardError> {
        let text = text.into();
        if text.is_empty() || text.len() > 256 * 1024 || targets.is_empty() {
            return Ok(false);
        }
        let state = self.state_rx.borrow().clone();
        if state.last_applied_text.as_deref() == Some(text.as_str()) {
            return Ok(false);
        }
        if state.last_copy_sent
            && state.history.first().is_some_and(|item| item.source.is_none() && item.png.is_none() && item.text == text)
        {
            return Ok(false);
        }
        self.send_text(text, targets).await.map(|(_, results)| any_sent(&results))
    }

    /// Handle a local OS PNG clipboard change: validates PNG magic bytes and
    /// size (`<= 64 MiB`), suppresses echoes of PNGs recently applied from a
    /// remote peer or already sent, and sends fresh local copies to `targets`.
    /// Returns whether it was sent to any of them.
    pub async fn publish_local_png(
        &self,
        png: Vec<u8>,
        targets: &[PeerId],
    ) -> Result<bool, ClipboardError> {
        clipboard::validate_png(&png)?;
        if targets.is_empty() {
            return Ok(false);
        }
        let hash_bytes = sha256_bytes(&png);
        let hash_hex = format_hex(&hash_bytes);
        let state = self.state_rx.borrow().clone();
        if state.last_applied_png_hash == Some(hash_bytes)
            || state.last_applied_png.as_deref() == Some(png.as_slice())
        {
            return Ok(false);
        }
        if state.last_copy_sent
            && state.history.first().is_some_and(|item| item.source.is_none() && item.hash == hash_hex)
        {
            return Ok(false);
        }
        self.send_png(png, targets).await.map(|(_, results)| any_sent(&results))
    }

    pub async fn clear_history(&self) {
        let _ = self.cmd_tx.send(Cmd::ClearHistory).await;
    }
}

fn any_sent(results: &[(PeerId, OperationState)]) -> bool {
    results.iter().any(|(_, state)| *state == OperationState::Sent)
}

async fn run_clipboard_actor(
    peers: PeersHandle,
    mut cmd_rx: mpsc::Receiver<Cmd>,
    self_tx: mpsc::Sender<Cmd>,
    state_tx: watch::Sender<ClipboardState>,
) {
    let ids = IdGen::new();
    let local_node_id = *peers.local_id().as_bytes();
    let outbox = Outbox::new(
        peers,
        LinkPreference::Fastest,
        clipboard::CAPABILITY_NAME,
        clipboard::CAPABILITY_MAJOR,
    );
    let mut state = ClipboardState::default();
    let mut last_copy = None;
    let mut seen_order: VecDeque<(PeerId, OperationId)> = VecDeque::new();
    let mut seen_set: HashSet<(PeerId, OperationId)> = HashSet::new();

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Cmd::SendText {
                text,
                targets,
                reply,
            } => {
                let op_id = OperationId(ids.next());
                let hash = hex_sha256(text.as_bytes());
                push_history(
                    &mut state.history,
                    ClipboardItem {
                        hash,
                        text: text.clone(),
                        png: None,
                        source: None,
                        operation_id: op_id,
                    },
                );

                let encoded = clipboard::encode_text(local_node_id, op_id.0, text);
                last_copy = Some(op_id);
                state.last_copy_sent = false;
                let _ = state_tx.send(state.clone());
                send_copy(&outbox, &self_tx, op_id, targets, Publication::Record(encoded), reply).await;
            }
            Cmd::SendPng {
                png,
                targets,
                reply,
            } => {
                if let Err(err) = clipboard::validate_png(&png) {
                    let _ = reply.send(Err(err.into()));
                    continue;
                }
                let op_id = OperationId(ids.next());
                let png = bytes::Bytes::from(png);
                let digest = sha256_bytes(&png);
                let hash = format_hex(&digest);
                let summary = format_png_summary(png.len());
                push_history(
                    &mut state.history,
                    ClipboardItem {
                        hash,
                        text: summary,
                        png: Some(png.clone()),
                        source: None,
                        operation_id: op_id,
                    },
                );

                let publication = if png.len() > clipboard::INLINE_PNG_BYTES {
                    Publication::Stream(
                        clipboard::png_header(op_id.0, png.len() as u32, digest),
                        png,
                    )
                } else {
                    Publication::Record(clipboard::encode_png(local_node_id, op_id.0, png.to_vec()))
                };
                last_copy = Some(op_id);
                state.last_copy_sent = false;
                let _ = state_tx.send(state.clone());
                send_copy(&outbox, &self_tx, op_id, targets, publication, reply).await;
            }
            Cmd::Sent(op_id) => {
                state.outbound_sent_count += 1;
                state.last_copy_sent |= last_copy == Some(op_id);
                let _ = state_tx.send(state.clone());
            }
            Cmd::SendsEnded { op_id, results, reply } => {
                let _ = reply.send(Ok((op_id, results)));
            }
            Cmd::ReceiveFromPeer {
                source,
                op_id,
                text,
                reply,
            } => {
                let applied = apply_incoming(
                    &mut state,
                    &mut seen_order,
                    &mut seen_set,
                    source,
                    op_id,
                    text,
                );
                if applied {
                    let _ = state_tx.send(state.clone());
                }
                if let Some(tx) = reply {
                    let _ = tx.send(applied);
                }
            }
            Cmd::ReceivePngFromPeer {
                source,
                op_id,
                png,
                reply,
            } => {
                let applied = if clipboard::validate_png(&png).is_ok() {
                    apply_incoming_png(
                        &mut state,
                        &mut seen_order,
                        &mut seen_set,
                        source,
                        op_id,
                        png,
                    )
                } else {
                    false
                };
                if applied {
                    let _ = state_tx.send(state.clone());
                }
                if let Some(tx) = reply {
                    let _ = tx.send(applied);
                }
            }
            Cmd::WireEvent {
                peer,
                event,
            } => match event {
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == clipboard::PUBLISH_TYPE_URL => {
                    if let Ok(publish) = clipboard::decode_publish(&payload) {
                        let revision = OperationId(publish.revision);
                        let applied = match clipboard::decode_content(publish) {
                            Some(clipboard::ClipboardContent::Text(text)) => apply_incoming(
                                &mut state,
                                &mut seen_order,
                                &mut seen_set,
                                peer,
                                revision,
                                text,
                            ),
                            Some(clipboard::ClipboardContent::Png(png))
                                if png.len() <= clipboard::INLINE_PNG_BYTES
                                    && clipboard::validate_png(&png).is_ok() =>
                            {
                                apply_incoming_png(
                                    &mut state,
                                    &mut seen_order,
                                    &mut seen_set,
                                    peer,
                                    revision,
                                    png,
                                )
                            }
                            _ => false,
                        };
                        if applied {
                            let _ = state_tx.send(state.clone());
                        }
                    }
                }
                _ => {}
            },
            Cmd::ClearHistory => {
                state.history.clear();
                let _ = state_tx.send(state.clone());
            }
        }
    }
}

#[derive(Clone)]
enum Publication {
    Record(Vec<u8>),
    Stream([u8; 44], bytes::Bytes),
}

/// Queues a copy for each device, and replies once it has been sent to all or failed.
async fn send_copy(
    outbox: &Outbox,
    self_tx: &mpsc::Sender<Cmd>,
    op_id: OperationId,
    targets: Vec<PeerId>,
    publication: Publication,
    reply: SendReply,
) {
    let mut sending = Vec::with_capacity(targets.len());
    for target in targets {
        let (tx, rx) = oneshot::channel();
        let (self_tx, publication) = (self_tx.clone(), publication.clone());
        outbox
            .queue(target, move |opened| async move {
                let state = match publish(opened, &publication).await {
                    Ok(()) => {
                        let _ = self_tx.send(Cmd::Sent(op_id)).await;
                        OperationState::Sent
                    }
                    Err(reason) => OperationState::Failed { reason },
                };
                let _ = tx.send(state);
            })
            .await;
        sending.push((target, rx));
    }
    let self_tx = self_tx.clone();
    tokio::spawn(async move {
        let mut results = Vec::with_capacity(sending.len());
        for (target, rx) in sending {
            let state = rx.await.unwrap_or_else(|e| OperationState::Failed { reason: e.to_string() });
            results.push((target, state));
        }
        let _ = self_tx.send(Cmd::SendsEnded { op_id, results, reply }).await;
    });
}

async fn publish(
    opened: Result<Channel, OutboxError>,
    publication: &Publication,
) -> Result<(), String> {
    let Channel { session, id } = opened.map_err(|e| e.to_string())?;
    let send = async {
        match publication {
            Publication::Record(encoded) => {
                session.send_record(id, clipboard::PUBLISH_TYPE_URL, encoded.clone()).await
            }
            Publication::Stream(header, png) => {
                let mut stream = session.open_stream(id, clipboard::PNG_STREAM_TYPE_URL).await?;
                stream.send.write_all(header).await?;
                for chunk in png.chunks(64 * 1024) {
                    stream.send.write_all(chunk).await?;
                }
                stream.send.finish()
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(120), send)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

fn record_seen_op(
    seen_order: &mut VecDeque<(PeerId, OperationId)>,
    seen_set: &mut HashSet<(PeerId, OperationId)>,
    source: PeerId,
    op_id: OperationId,
) -> bool {
    let key = (source, op_id);
    if seen_set.contains(&key) {
        return false;
    }
    if seen_order.len() >= MAX_SEEN_OPS
        && let Some(evicted) = seen_order.pop_front()
    {
        seen_set.remove(&evicted);
    }
    seen_order.push_back(key);
    seen_set.insert(key);
    true
}

fn apply_incoming(
    state: &mut ClipboardState,
    seen_order: &mut VecDeque<(PeerId, OperationId)>,
    seen_set: &mut HashSet<(PeerId, OperationId)>,
    source: PeerId,
    op_id: OperationId,
    text: String,
) -> bool {
    if !record_seen_op(seen_order, seen_set, source, op_id) {
        return false;
    }

    let hash = hex_sha256(text.as_bytes());
    push_history(
        &mut state.history,
        ClipboardItem {
            hash,
            text: text.clone(),
            png: None,
            source: Some(source),
            operation_id: op_id,
        },
    );
    state.last_applied_text = Some(text);
    true
}

fn apply_incoming_png(
    state: &mut ClipboardState,
    seen_order: &mut VecDeque<(PeerId, OperationId)>,
    seen_set: &mut HashSet<(PeerId, OperationId)>,
    source: PeerId,
    op_id: OperationId,
    png: Vec<u8>,
) -> bool {
    if !record_seen_op(seen_order, seen_set, source, op_id) {
        return false;
    }

    let png = bytes::Bytes::from(png);
    let hash_bytes = sha256_bytes(&png);
    let hash = format_hex(&hash_bytes);
    let summary = format_png_summary(png.len());
    push_history(
        &mut state.history,
        ClipboardItem {
            hash,
            text: summary,
            png: Some(png.clone()),
            source: Some(source),
            operation_id: op_id,
        },
    );
    state.last_applied_png = Some(png);
    state.last_applied_png_hash = Some(hash_bytes);
    true
}

fn format_png_summary(len: usize) -> String {
    if len >= 1024 {
        format!("[PNG image · {:.1} KiB]", len as f64 / 1024.0)
    } else {
        format!("[PNG image · {len} B]")
    }
}

fn push_history(history: &mut Vec<ClipboardItem>, item: ClipboardItem) {
    history.retain(|existing| existing.hash != item.hash);
    history.insert(0, item);
    history.truncate(MAX_HISTORY);
    let mut remaining = clipboard::MAX_PNG_BYTES;
    history.retain(|entry| {
        let size = entry.png.as_ref().map_or(0, |p| p.len());
        if size > remaining {
            return false;
        }
        remaining -= size;
        true
    });
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn format_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn hex_sha256(bytes: &[u8]) -> String {
    format_hex(&sha256_bytes(bytes))
}
