//! `FilesHandle`: real 0-RTT in-band `StreamHeader` file transfers over
//! `anchor/2` QUIC with `.anchor-incoming-*` staging and SHA-256 verification.

use std::{
    collections::{HashMap, HashSet},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anchor_sdk::{
    LinkPreference, PeerEvent, PeerId, PeersHandle, Session, SessionEvent, SessionGen, files,
};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::{
    services::system::{EnvironmentCapabilities, SystemHandle},
    types::{IdGen, OperationId, OperationState},
};

/// Free space a received file must leave on the disk.
const DISK_RESERVE_BYTES: u64 = 100 * 1024 * 1024;
/// Chunk size used for streaming file I/O and QUIC send/recv loops (64 KiB).
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
/// Chunk size used for reading a file that's being sent.
const SEND_CHUNK_BYTES: usize = 256 * 1024;
/// Chunks read ahead of the network.
const SEND_AHEAD: usize = 4;
/// Minimum time interval between live progress publications.
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferDirection {
    Send,
    Receive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferRecord {
    pub id: OperationId,
    pub peer: PeerId,
    pub file_name: String,
    pub direction: TransferDirection,
    pub size_bytes: u64,
    pub bytes_done: u64,
    pub final_path: Option<PathBuf>,
    pub state: OperationState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilesState {
    pub shared_folder: PathBuf,
    pub transfers: Vec<TransferRecord>,
}

#[derive(Debug, Error)]
pub enum FileError {
    #[error("peer is not connected")]
    PeerNotConnected,
    #[error("peer does not advertise files capability")]
    CapabilityUnavailable,
    #[error("invalid file name")]
    InvalidFileName,
    #[error("integrity verification failed: expected hash mismatch")]
    IntegrityMismatch,
    #[error("remote peer rejected or failed transfer: {0}")]
    RemoteFailed(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("file service shut down")]
    Closed,
}

enum Cmd {
    SetSharedFolder(PathBuf),
    SendFiles {
        peer: PeerId,
        paths: Vec<PathBuf>,
        reply: oneshot::Sender<Result<Vec<OperationId>, FileError>>,
    },
    ReceiveStaged {
        peer: PeerId,
        file_name: String,
        bytes: Vec<u8>,
        expected_sha256: [u8; 32],
        reply: oneshot::Sender<Result<(OperationId, PathBuf), FileError>>,
    },
    StreamOpened {
        peer: PeerId,
        quic_stream_id: u64,
        /// Dropped when no more data is wanted.
        reading: oneshot::Sender<()>,
    },
    StreamChunk {
        peer: PeerId,
        quic_stream_id: u64,
        chunk: Vec<u8>,
    },
    StreamFinished {
        peer: PeerId,
        quic_stream_id: u64,
    },
    StreamFailed {
        peer: PeerId,
        quic_stream_id: u64,
        reason: String,
    },
    WireEvent {
        peer: PeerId,
        generation: SessionGen,
        event: SessionEvent,
    },
    PeerConnected {
        peer: PeerId,
        generation: SessionGen,
    },
    PeerDisconnected {
        peer: PeerId,
        generation: SessionGen,
    },
    ClearHistory,
}

/// Cheap-to-clone actor handle for per-peer 0-RTT in-band QUIC file transfers.
#[derive(Clone)]
pub struct FilesHandle {
    cmd_tx: mpsc::Sender<Cmd>,
    state_rx: watch::Receiver<FilesState>,
}

impl FilesHandle {
    pub fn spawn(peers: PeersHandle, shared_folder: PathBuf) -> Self {
        let system = SystemHandle::new(EnvironmentCapabilities::default());
        Self::spawn_with_clipboard(peers, shared_folder, system, None)
    }

    pub(crate) fn spawn_with_clipboard(
        peers: PeersHandle,
        shared_folder: PathBuf,
        system: SystemHandle,
        clipboard: Option<crate::ClipboardHandle>,
    ) -> Self {
        let initial = FilesState {
            shared_folder,
            transfers: Vec::new(),
        };
        let (cmd_tx, cmd_rx) = mpsc::channel(128);
        let (state_tx, state_rx) = watch::channel(initial.clone());

        let mut peer_events = peers.subscribe();
        let ev_tx = cmd_tx.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::Connected {
                        peer, generation, ..
                    }) => {
                        let _ = ev_tx.send(Cmd::PeerConnected { peer, generation }).await;
                    }
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        let _ = ev_tx.send(Cmd::PeerDisconnected { peer, generation }).await;
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event,
                    }) => {
                        let _ = ev_tx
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

        let self_tx = cmd_tx.clone();
        tokio::spawn(run_files_actor(
            peers, initial, cmd_rx, self_tx, state_tx, system, clipboard,
        ));
        Self { cmd_tx, state_rx }
    }

    pub fn state(&self) -> FilesState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<FilesState> {
        self.state_rx.clone()
    }

    pub async fn set_shared_folder(&self, path: PathBuf) {
        let _ = self.cmd_tx.send(Cmd::SetSharedFolder(path)).await;
    }

    /// Stream one or more files to `peer` over 0-RTT in-band `StreamHeader` QUIC streams.
    pub async fn send_files(
        &self,
        peer: PeerId,
        paths: Vec<PathBuf>,
    ) -> Result<Vec<OperationId>, FileError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::SendFiles {
                peer,
                paths,
                reply: tx,
            })
            .await
            .map_err(|_| FileError::Closed)?;
        rx.await.map_err(|_| FileError::Closed)?
    }

    /// Stage an incoming file into `.anchor-incoming-*`, verify its SHA-256
    /// digest, and atomically rename into `shared_folder` only on match.
    pub async fn receive_staged_file(
        &self,
        peer: PeerId,
        file_name: impl Into<String>,
        bytes: Vec<u8>,
        expected_sha256: [u8; 32],
    ) -> Result<(OperationId, PathBuf), FileError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Cmd::ReceiveStaged {
                peer,
                file_name: file_name.into(),
                bytes,
                expected_sha256,
                reply: tx,
            })
            .await
            .map_err(|_| FileError::Closed)?;
        rx.await.map_err(|_| FileError::Closed)?
    }

    pub async fn clear_history(&self) {
        let _ = self.cmd_tx.send(Cmd::ClearHistory).await;
    }
}

struct PendingFileOffer {
    op_id: OperationId,
    file_name: String,
    size: u64,
    expected_sha256: [u8; 32],
}

/// Data arriving on one stream, which can start before its offer does.
struct InboundStreamSink {
    staging_path: PathBuf,
    file: Option<std::fs::File>,
    hasher: Sha256,
    bytes_received: u64,
    /// The offered size once known. Until then, the most any file may have.
    max_bytes: u64,
    offered: bool,
    last_emitted_bytes: u64,
    last_emitted_at: Instant,
    finished: bool,
    final_sha256: Option<[u8; 32]>,
    failed: Option<String>,
    /// Dropping this stops the stream.
    reading: Option<oneshot::Sender<()>>,
}

impl InboundStreamSink {
    fn new(shared_folder: &Path, ids: &IdGen, limit: u64, reading: oneshot::Sender<()>) -> Self {
        Self {
            staging_path: shared_folder.join(format!(".anchor-part-{}", ids.next())),
            file: None,
            hasher: Sha256::new(),
            bytes_received: 0,
            max_bytes: limit,
            offered: false,
            last_emitted_bytes: 0,
            last_emitted_at: Instant::now(),
            finished: false,
            final_sha256: None,
            failed: None,
            reading: Some(reading),
        }
    }

    fn file(&mut self) -> std::io::Result<&mut std::fs::File> {
        if self.file.is_none() {
            if let Some(folder) = self.staging_path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            self.file = Some(std::fs::File::create(&self.staging_path)?);
        }
        Ok(self.file.as_mut().expect("just opened"))
    }

    fn set_offered_size(&mut self, size: u64) {
        self.max_bytes = size;
        self.offered = true;
        self.check_size(self.bytes_received);
    }

    fn check_size(&mut self, bytes: u64) -> bool {
        if bytes <= self.max_bytes {
            return true;
        }
        self.fail(if self.offered {
            "more data arrived than the sender said".into()
        } else {
            format!("larger than the {} limit", size_text(self.max_bytes))
        });
        false
    }

    fn write_chunk(&mut self, chunk: &[u8]) {
        if self.finished || !self.check_size(self.bytes_received + chunk.len() as u64) {
            return;
        }
        if let Err(e) = self.file().and_then(|file| file.write_all(chunk)) {
            self.fail(format!("couldn't save it: {e}"));
            return;
        }
        self.hasher.update(chunk);
        self.bytes_received += chunk.len() as u64;
    }

    fn finish(&mut self) {
        if self.finished {
            return;
        }
        // An empty file has no chunks to create it.
        if let Err(e) = self.file().and_then(|file| file.flush()) {
            self.fail(format!("couldn't save it: {e}"));
            return;
        }
        self.file = None;
        self.final_sha256 = Some(std::mem::take(&mut self.hasher).finalize().into());
        self.finished = true;
    }

    /// Stops the stream and removes what was saved of it.
    fn fail(&mut self, reason: String) {
        self.failed.get_or_insert(reason);
        self.finished = true;
        self.reading = None;
        self.remove_file();
    }

    fn remove_file(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.staging_path);
    }
}

impl Drop for InboundStreamSink {
    fn drop(&mut self) {
        self.remove_file();
    }
}

/// Rounded up, so a file just over a limit doesn't look equal to it.
fn size_text(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if bytes >= 1024 * MIB {
        format!("{} GiB", (bytes as f64 / (1024 * MIB) as f64 * 10.0).ceil() / 10.0)
    } else {
        format!("{} MiB", bytes.div_ceil(MIB))
    }
}

/// Why a file of `size` bytes can't be received, if it can't. `on_disk` of them
/// are saved already, and other transfers still need `promised` bytes.
fn refusal(size: u64, limit: u64, on_disk: u64, promised: u64, free: Option<u64>) -> Option<String> {
    if size > limit {
        return Some(format!(
            "it's {}, over the {} limit in Settings",
            size_text(size),
            size_text(limit)
        ));
    }
    let needed = size.saturating_sub(on_disk);
    let free = free?.saturating_sub(promised).saturating_sub(DISK_RESERVE_BYTES);
    (needed > free).then(|| {
        format!("not enough disk space: it needs {}, {} is free", size_text(needed), size_text(free))
    })
}

/// Free space on the disk holding `folder`, if the system can tell.
#[cfg(unix)]
fn free_space(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut disk = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `folder` ends in NUL, and `disk` is only read once it's filled in.
    let disk = unsafe {
        if libc::statvfs(folder.as_ptr(), disk.as_mut_ptr()) != 0 {
            return None;
        }
        disk.assume_init()
    };
    // Some network folders report a size of 0.
    (disk.f_blocks > 0).then(|| (disk.f_bavail as u64).saturating_mul(disk.f_frsize as u64))
}

#[cfg(not(unix))]
fn free_space(_folder: &Path) -> Option<u64> {
    None
}

fn update_transfer_progress(
    state: &mut FilesState,
    state_tx: &watch::Sender<FilesState>,
    op_id: OperationId,
    bytes_done: u64,
) {
    if let Some(rec) = state.transfers.iter_mut().find(|t| t.id == op_id) {
        rec.bytes_done = bytes_done;
        let _ = state_tx.send(state.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn try_finalize_inbound_transfer(
    peer: PeerId,
    transfer_id: &[u8; 16],
    quic_stream_id: u64,
    pending_offers: &mut HashMap<(PeerId, [u8; 16]), PendingFileOffer>,
    inbound_streams: &mut HashMap<(PeerId, u64), InboundStreamSink>,
    stream_to_transfer: &mut HashMap<(PeerId, u64), [u8; 16]>,
    transfer_to_stream: &mut HashMap<(PeerId, [u8; 16]), u64>,
    state: &mut FilesState,
    state_tx: &watch::Sender<FilesState>,
) {
    let stream_ready = inbound_streams
        .get(&(peer, quic_stream_id))
        .is_some_and(|s| s.finished || s.failed.is_some());
    if !stream_ready || !pending_offers.contains_key(&(peer, *transfer_id)) {
        return;
    }
    let Some(offer) = pending_offers.remove(&(peer, *transfer_id)) else {
        return;
    };
    let Some(mut sink) = inbound_streams.remove(&(peer, quic_stream_id)) else {
        return;
    };
    stream_to_transfer.remove(&(peer, quic_stream_id));
    transfer_to_stream.remove(&(peer, *transfer_id));

    if let Some(reason) = sink.failed.take() {
        if let Some(rec) = state.transfers.iter_mut().find(|t| t.id == offer.op_id) {
            rec.bytes_done = sink.bytes_received;
            rec.state = OperationState::Failed { reason };
        }
        let _ = state_tx.send(state.clone());
        return;
    }

    let hash_matches = sink.final_sha256 == Some(offer.expected_sha256);
    if !hash_matches {
        if let Some(rec) = state.transfers.iter_mut().find(|t| t.id == offer.op_id) {
            rec.bytes_done = sink.bytes_received;
            rec.state = OperationState::Failed {
                reason: "sha256 integrity mismatch".into(),
            };
        }
        let _ = state_tx.send(state.clone());
        return;
    }

    let final_path = state.shared_folder.join(&offer.file_name);
    let rename_res = std::fs::rename(&sink.staging_path, &final_path);
    if let Some(rec) = state.transfers.iter_mut().find(|t| t.id == offer.op_id) {
        rec.size_bytes = sink.bytes_received;
        rec.bytes_done = sink.bytes_received;
        match rename_res {
            Ok(()) => {
                rec.final_path = Some(final_path);
                rec.state = OperationState::Completed;
            }
            Err(e) => {
                rec.final_path = None;
                rec.state = OperationState::Failed {
                    reason: e.to_string(),
                };
            }
        }
    }
    let _ = state_tx.send(state.clone());
}

async fn run_files_actor(
    peers: PeersHandle,
    mut state: FilesState,
    mut cmd_rx: mpsc::Receiver<Cmd>,
    self_tx: mpsc::Sender<Cmd>,
    state_tx: watch::Sender<FilesState>,
    system: SystemHandle,
    clipboard: Option<crate::ClipboardHandle>,
) {
    let ids = IdGen::new();
    let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
    let mut pending_offers: HashMap<(PeerId, [u8; 16]), PendingFileOffer> = HashMap::new();
    let mut inbound_streams: HashMap<(PeerId, u64), InboundStreamSink> = HashMap::new();
    let mut stream_to_transfer: HashMap<(PeerId, u64), [u8; 16]> = HashMap::new();
    let mut transfer_to_stream: HashMap<(PeerId, [u8; 16]), u64> = HashMap::new();
    let mut refused: HashSet<(PeerId, [u8; 16])> = HashSet::new();
    let mut refused_streams: HashSet<(PeerId, u64)> = HashSet::new();

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Cmd::SetSharedFolder(path) => {
                state.shared_folder = path;
                let _ = state_tx.send(state.clone());
            }
            Cmd::PeerConnected { peer, generation } => {
                // Spawn an inbound stream accept loop for this session so incoming
                // in-band file streams are received and verified automatically.
                if let Ok(Some((cur_gen, session))) =
                    peers.session_for(peer, LinkPreference::Fastest).await
                    && cur_gen == generation
                {
                    spawn_inbound_stream_accepter(
                        peer,
                        session,
                        self_tx.clone(),
                        clipboard.clone(),
                    );
                }
            }
            Cmd::PeerDisconnected { peer, generation } => {
                open_outbound.remove(&(peer, generation));
                let mut changed = false;
                pending_offers.retain(|(p, _), offer| {
                    if *p == peer {
                        if let Some(rec) = state.transfers.iter_mut().find(|t| t.id == offer.op_id)
                            && matches!(rec.state, OperationState::Accepted | OperationState::Queued)
                        {
                            rec.state = OperationState::Failed {
                                reason: "peer disconnected".into(),
                            };
                            changed = true;
                        }
                        false
                    } else {
                        true
                    }
                });
                inbound_streams.retain(|(p, _), _| *p != peer);
                refused.retain(|(p, _)| *p != peer);
                refused_streams.retain(|(p, _)| *p != peer);
                stream_to_transfer.retain(|(p, _), _| *p != peer);
                transfer_to_stream.retain(|(p, _), _| *p != peer);
                for rec in &mut state.transfers {
                    if rec.peer == peer
                        && matches!(
                            rec.state,
                            OperationState::Queued | OperationState::Sent | OperationState::Accepted
                        )
                    {
                        rec.state = OperationState::Failed {
                            reason: "peer disconnected".into(),
                        };
                        changed = true;
                    }
                }
                if changed {
                    let _ = state_tx.send(state.clone());
                }
            }
            Cmd::StreamOpened {
                peer,
                quic_stream_id,
                reading,
            } => {
                if refused_streams.remove(&(peer, quic_stream_id)) {
                    continue;
                }
                let limit = system.state().settings.max_receive_bytes();
                let mut sink = InboundStreamSink::new(&state.shared_folder, &ids, limit, reading);
                if let Some(tid) = stream_to_transfer.get(&(peer, quic_stream_id))
                    && let Some(offer) = pending_offers.get(&(peer, *tid))
                {
                    sink.set_offered_size(offer.size);
                }
                inbound_streams.insert((peer, quic_stream_id), sink);
            }
            Cmd::StreamChunk {
                peer,
                quic_stream_id,
                chunk,
            } => {
                // A stream that was stopped can still have data on the way.
                let Some(sink) = inbound_streams.get_mut(&(peer, quic_stream_id)) else {
                    continue;
                };
                sink.write_chunk(&chunk);

                if let Some(tid) = stream_to_transfer.get(&(peer, quic_stream_id)).copied()
                    && let Some(offer) = pending_offers.get(&(peer, tid))
                {
                    if sink.finished {
                        try_finalize_inbound_transfer(
                            peer,
                            &tid,
                            quic_stream_id,
                            &mut pending_offers,
                            &mut inbound_streams,
                            &mut stream_to_transfer,
                            &mut transfer_to_stream,
                            &mut state,
                            &state_tx,
                        );
                    } else if sink.last_emitted_at.elapsed() >= PROGRESS_EMIT_INTERVAL {
                        let op_id = offer.op_id;
                        let done = sink.bytes_received;
                        sink.last_emitted_bytes = done;
                        sink.last_emitted_at = Instant::now();
                        update_transfer_progress(&mut state, &state_tx, op_id, done);
                    }
                }
            }
            Cmd::StreamFinished {
                peer,
                quic_stream_id,
            } => {
                let Some(sink) = inbound_streams.get_mut(&(peer, quic_stream_id)) else {
                    continue;
                };
                sink.finish();
                if let Some(tid) = stream_to_transfer.get(&(peer, quic_stream_id)).copied() {
                    try_finalize_inbound_transfer(
                        peer,
                        &tid,
                        quic_stream_id,
                        &mut pending_offers,
                        &mut inbound_streams,
                        &mut stream_to_transfer,
                        &mut transfer_to_stream,
                        &mut state,
                        &state_tx,
                    );
                }
            }
            Cmd::StreamFailed {
                peer,
                quic_stream_id,
                reason,
            } => {
                let Some(sink) = inbound_streams.get_mut(&(peer, quic_stream_id)) else {
                    continue;
                };
                sink.fail(reason);
                if let Some(tid) = stream_to_transfer.get(&(peer, quic_stream_id)).copied() {
                    try_finalize_inbound_transfer(
                        peer,
                        &tid,
                        quic_stream_id,
                        &mut pending_offers,
                        &mut inbound_streams,
                        &mut stream_to_transfer,
                        &mut transfer_to_stream,
                        &mut state,
                        &state_tx,
                    );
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
                } if capability_name == files::CAPABILITY_NAME
                    && capability_major == files::CAPABILITY_MAJOR =>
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
                        // Cache inbound capability so Desktop can also send files to peers
                        // (like Android) that open `org.anchor.files@1` on Desktop.
                        open_outbound.insert((peer, generation), capability_session_id);
                    }
                }
                SessionEvent::CapabilityRecord {
                    capability_session_id,
                    type_url,
                    payload,
                } if type_url == files::OFFER_TYPE_URL => {
                    open_outbound.insert((peer, generation), capability_session_id);
                    if let Ok(offer) = files::decode_offer(&payload) {
                        let safe_name = sanitize_file_name(&offer.filename);
                        let mut accepted = false;
                        let valid = offer.transfer_id.len() == 16
                            && offer.sha256.len() == 32
                            && safe_name.is_some();
                        if valid && let Some(safe_name) = safe_name {
                            let mut tid = [0u8; 16];
                            tid.copy_from_slice(&offer.transfer_id);
                            let mut sha = [0u8; 32];
                            sha.copy_from_slice(&offer.sha256);

                            let op_id = OperationId(ids.next());
                            let received = |key: &(PeerId, [u8; 16])| {
                                transfer_to_stream
                                    .get(key)
                                    .and_then(|sid| inbound_streams.get(&(key.0, *sid)))
                                    .map_or(0, |s| s.bytes_received)
                            };
                            let already_received = received(&(peer, tid));
                            let promised = pending_offers
                                .iter()
                                .map(|(key, offer)| offer.size.saturating_sub(received(key)))
                                .fold(0, u64::saturating_add);
                            let _ = std::fs::create_dir_all(&state.shared_folder);
                            let reason = refusal(
                                offer.byte_length,
                                system.state().settings.max_receive_bytes(),
                                already_received,
                                promised,
                                free_space(&state.shared_folder),
                            );
                            accepted = reason.is_none();

                            state.transfers.insert(
                                0,
                                TransferRecord {
                                    id: op_id,
                                    peer,
                                    file_name: safe_name.clone(),
                                    direction: TransferDirection::Receive,
                                    size_bytes: offer.byte_length,
                                    bytes_done: already_received,
                                    final_path: None,
                                    state: match &reason {
                                        None => OperationState::Accepted,
                                        Some(reason) => OperationState::Failed {
                                            reason: reason.clone(),
                                        },
                                    },
                                },
                            );
                            let _ = state_tx.send(state.clone());

                            if let Some(reason) = reason {
                                system.push_log(format!("files: refused {safe_name}: {reason}"));
                                if let Some(sid) = transfer_to_stream.remove(&(peer, tid)) {
                                    stream_to_transfer.remove(&(peer, sid));
                                    if inbound_streams.remove(&(peer, sid)).is_none() {
                                        refused_streams.insert((peer, sid));
                                    }
                                } else {
                                    refused.insert((peer, tid));
                                }
                            } else {
                                pending_offers.insert(
                                    (peer, tid),
                                    PendingFileOffer {
                                        op_id,
                                        file_name: safe_name,
                                        size: offer.byte_length,
                                        expected_sha256: sha,
                                    },
                                );
                                if let Some(sid) = transfer_to_stream.get(&(peer, tid)).copied() {
                                    if let Some(sink) = inbound_streams.get_mut(&(peer, sid)) {
                                        sink.set_offered_size(offer.byte_length);
                                    }
                                    try_finalize_inbound_transfer(
                                        peer,
                                        &tid,
                                        sid,
                                        &mut pending_offers,
                                        &mut inbound_streams,
                                        &mut stream_to_transfer,
                                        &mut transfer_to_stream,
                                        &mut state,
                                        &state_tx,
                                    );
                                }
                            }
                        }
                        if let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::Fastest).await
                            && cur_gen == generation
                        {
                            let decision = files::encode_decision(files::FileDecision {
                                transfer_id: offer.transfer_id,
                                accepted,
                                ..Default::default()
                            });
                            let _ = session
                                .send_record(
                                    capability_session_id,
                                    files::DECISION_TYPE_URL,
                                    decision,
                                )
                                .await;
                        }
                    }
                }
                SessionEvent::CapabilityRecord {
                    type_url, payload, ..
                } if type_url == files::CONTENT_START_TYPE_URL => {
                    if let Ok(start) = files::decode_content_start(&payload)
                        && start.transfer_id.len() == 16
                    {
                        let mut tid = [0u8; 16];
                        tid.copy_from_slice(&start.transfer_id);
                        if refused.remove(&(peer, tid)) {
                            let stream = (peer, start.quic_stream_id);
                            if inbound_streams.remove(&stream).is_none() {
                                refused_streams.insert(stream);
                            }
                            continue;
                        }
                        stream_to_transfer.insert((peer, start.quic_stream_id), tid);
                        transfer_to_stream.insert((peer, tid), start.quic_stream_id);

                        if let Some(offer) = pending_offers.get(&(peer, tid))
                            && let Some(sink) =
                                inbound_streams.get_mut(&(peer, start.quic_stream_id))
                        {
                            sink.set_offered_size(offer.size);
                            let op_id = offer.op_id;
                            let done = sink.bytes_received;
                            sink.last_emitted_bytes = done;
                            sink.last_emitted_at = Instant::now();
                            update_transfer_progress(&mut state, &state_tx, op_id, done);
                        }

                        try_finalize_inbound_transfer(
                            peer,
                            &tid,
                            start.quic_stream_id,
                            &mut pending_offers,
                            &mut inbound_streams,
                            &mut stream_to_transfer,
                            &mut transfer_to_stream,
                            &mut state,
                            &state_tx,
                        );
                    }
                }
                _ => {}
            },
            Cmd::SendFiles { peer, paths, reply } => {
                let Some((session_gen, session)) = peers
                    .session_for(peer, LinkPreference::Fastest)
                    .await
                    .ok()
                    .flatten()
                else {
                    let _ = reply.send(Err(FileError::PeerNotConnected));
                    continue;
                };

                let cap_id = match ensure_files_capability(
                    &peers,
                    peer,
                    session_gen,
                    &session,
                    &mut open_outbound,
                )
                .await
                {
                    Ok(id) => id,
                    Err(e) => {
                        let _ = reply.send(Err(e));
                        continue;
                    }
                };

                let mut op_ids = Vec::with_capacity(paths.len());
                for path in paths {
                    let id = OperationId(ids.next());
                    let file_name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("unnamed")
                        .to_string();
                    let mut file = match std::fs::File::open(&path) {
                        Ok(f) => f,
                        Err(e) => {
                            state.transfers.insert(
                                0,
                                TransferRecord {
                                    id,
                                    peer,
                                    file_name,
                                    direction: TransferDirection::Send,
                                    size_bytes: 0,
                                    bytes_done: 0,
                                    final_path: Some(path),
                                    state: OperationState::Failed {
                                        reason: e.to_string(),
                                    },
                                },
                            );
                            let _ = state_tx.send(state.clone());
                            op_ids.push(id);
                            continue;
                        }
                    };
                    let size_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);

                    // Immediately publish the in-progress transfer record before hashing/streaming.
                    state.transfers.insert(
                        0,
                        TransferRecord {
                            id,
                            peer,
                            file_name: file_name.clone(),
                            direction: TransferDirection::Send,
                            size_bytes,
                            bytes_done: 0,
                            final_path: Some(path.clone()),
                            state: OperationState::Sent,
                        },
                    );
                    let _ = state_tx.send(state.clone());

                    let hashed = tokio::task::spawn_blocking(move || {
                        hash_file_streaming(&mut file).map(|(sha, size)| (file, sha, size))
                    })
                    .await
                    .unwrap_or_else(|e| Err(std::io::Error::other(e)));
                    let (file, sha256, actual_size) = match hashed {
                        Ok(res) => res,
                        Err(e) => {
                            if let Some(rec) = state.transfers.iter_mut().find(|t| t.id == id) {
                                rec.state = OperationState::Failed {
                                    reason: e.to_string(),
                                };
                            }
                            let _ = state_tx.send(state.clone());
                            op_ids.push(id);
                            continue;
                        }
                    };
                    if actual_size != size_bytes
                        && let Some(rec) = state.transfers.iter_mut().find(|t| t.id == id)
                    {
                        rec.size_bytes = actual_size;
                        let _ = state_tx.send(state.clone());
                    }

                    let transfer_res = stream_file_to_peer(
                        &session,
                        cap_id,
                        &file_name,
                        file,
                        actual_size,
                        sha256,
                        |done| update_transfer_progress(&mut state, &state_tx, id, done),
                    )
                    .await;

                    if let Some(rec) = state.transfers.iter_mut().find(|t| t.id == id) {
                        match transfer_res {
                            Ok(()) => {
                                rec.size_bytes = actual_size;
                                rec.bytes_done = actual_size;
                                rec.final_path = Some(path);
                                rec.state = OperationState::Completed;
                            }
                            Err(e) => {
                                rec.state = OperationState::Failed {
                                    reason: e.to_string(),
                                };
                            }
                        }
                    }
                    let _ = state_tx.send(state.clone());
                    op_ids.push(id);
                }
                let _ = reply.send(Ok(op_ids));
            }
            Cmd::ReceiveStaged {
                peer,
                file_name,
                bytes,
                expected_sha256,
                reply,
            } => {
                let id = OperationId(ids.next());
                let Some(safe_name) = sanitize_file_name(&file_name) else {
                    let _ = reply.send(Err(FileError::InvalidFileName));
                    continue;
                };
                if let Err(e) = std::fs::create_dir_all(&state.shared_folder) {
                    let _ = reply.send(Err(FileError::Io(e)));
                    continue;
                }
                let temp_path = state
                    .shared_folder
                    .join(format!(".anchor-incoming-{}-{}", id.0, safe_name));
                if let Err(e) = std::fs::write(&temp_path, &bytes) {
                    let _ = reply.send(Err(FileError::Io(e)));
                    continue;
                }

                let actual: [u8; 32] = Sha256::digest(&bytes).into();
                if actual != expected_sha256 {
                    let _ = std::fs::remove_file(&temp_path);
                    state.transfers.insert(
                        0,
                        TransferRecord {
                            id,
                            peer,
                            file_name: safe_name,
                            direction: TransferDirection::Receive,
                            size_bytes: bytes.len() as u64,
                            bytes_done: bytes.len() as u64,
                            final_path: None,
                            state: OperationState::Failed {
                                reason: "integrity hash mismatch".into(),
                            },
                        },
                    );
                    let _ = state_tx.send(state.clone());
                    let _ = reply.send(Err(FileError::IntegrityMismatch));
                    continue;
                }

                let final_path = state.shared_folder.join(&safe_name);
                if let Err(e) = std::fs::rename(&temp_path, &final_path) {
                    let _ = std::fs::remove_file(&temp_path);
                    let _ = reply.send(Err(FileError::Io(e)));
                    continue;
                }

                state.transfers.insert(
                    0,
                    TransferRecord {
                        id,
                        peer,
                        file_name: safe_name,
                        direction: TransferDirection::Receive,
                        size_bytes: bytes.len() as u64,
                        bytes_done: bytes.len() as u64,
                        final_path: Some(final_path.clone()),
                        state: OperationState::Completed,
                    },
                );
                let _ = state_tx.send(state.clone());
                let _ = reply.send(Ok((id, final_path)));
            }
            Cmd::ClearHistory => {
                state.transfers.clear();
                let _ = state_tx.send(state.clone());
            }
        }
    }
}

async fn ensure_files_capability(
    peers: &PeersHandle,
    peer: PeerId,
    session_gen: SessionGen,
    session: &Session,
    open_outbound: &mut HashMap<(PeerId, SessionGen), u64>,
) -> Result<u64, FileError> {
    if let Some(&cid) = open_outbound.get(&(peer, session_gen)) {
        return Ok(cid);
    }
    let Some((ep_id, _)) =
        session
            .peer()
            .find_capability(None, files::CAPABILITY_NAME, files::CAPABILITY_MAJOR)
    else {
        return Err(FileError::CapabilityUnavailable);
    };
    let ep_id = ep_id.to_string();
    let mut wait_rx = peers.subscribe();
    let (req_id, cid) = session
        .request_capability_open(&ep_id, files::CAPABILITY_NAME, files::CAPABILITY_MAJOR)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;

    let opened = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match wait_rx.recv().await {
                Ok(PeerEvent::SessionEvent {
                    peer: ev_peer,
                    generation: ev_gen,
                    event:
                        SessionEvent::CapabilityOpened {
                            response_to,
                            capability_session_id,
                        },
                }) if ev_peer == peer
                    && ev_gen == session_gen
                    && response_to == req_id
                    && capability_session_id == cid =>
                {
                    return Ok(cid);
                }
                Ok(PeerEvent::Disconnected {
                    peer: ev_peer,
                    generation: ev_gen,
                }) if ev_peer == peer && ev_gen == session_gen => {
                    return Err(FileError::PeerNotConnected);
                }
                Err(broadcast::error::RecvError::Closed) => return Err(FileError::Closed),
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| FileError::RemoteFailed("timed out waiting for CapabilityOpened".into()))??;

    open_outbound.insert((peer, session_gen), opened);
    Ok(opened)
}

fn hash_file_streaming(file: &mut std::fs::File) -> Result<([u8; 32], u64), std::io::Error> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; SEND_CHUNK_BYTES];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    file.seek(SeekFrom::Start(0))?;
    Ok((hasher.finalize().into(), total))
}

/// Reads `file` on a thread that may block, so a slow disk holds nothing else up.
fn read_ahead(mut file: std::fs::File) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel(SEND_AHEAD);
    tokio::task::spawn_blocking(move || {
        loop {
            let mut chunk = vec![0u8; SEND_CHUNK_BYTES];
            let read = file.read(&mut chunk);
            let done = !matches!(read, Ok(n) if n > 0);
            let sent = match read {
                Ok(0) => return,
                Ok(n) => {
                    chunk.truncate(n);
                    tx.blocking_send(Ok(chunk))
                }
                Err(e) => tx.blocking_send(Err(e)),
            };
            if done || sent.is_err() {
                return;
            }
        }
    });
    rx
}

/// Canonical `org.anchor.files@1` transfer (compatible with Android `FileTransferPlugin.kt`
/// and Rust peers):
/// 1. Control record: `FileOffer` (`OFFER_TYPE_URL`)
/// 2. Open in-band QUIC stream (`CONTENT_STREAM_TYPE_URL`)
/// 3. Control record: `FileContentStart` (`CONTENT_START_TYPE_URL`) with `quic_stream_id`
/// 4. Write raw bytes in chunks + FIN on the stream
/// 5. Control record: `FileComplete` (`COMPLETE_TYPE_URL`)
async fn stream_file_to_peer<F>(
    session: &Session,
    cap_id: u64,
    file_name: &str,
    file: std::fs::File,
    size_bytes: u64,
    sha256: [u8; 32],
    mut on_progress: F,
) -> Result<(), FileError>
where
    F: FnMut(u64),
{
    let mut transfer_id = [0u8; 16];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    transfer_id[..8].copy_from_slice(&(now as u64).to_be_bytes());
    transfer_id[8..16].copy_from_slice(&sha256[..8]);

    let offer = files::encode_offer(files::FileOffer {
        transfer_id: transfer_id.to_vec(),
        filename: file_name.to_string(),
        mime_type: "application/octet-stream".into(),
        byte_length: size_bytes,
        sha256: sha256.to_vec(),
    });
    session
        .send_record(cap_id, files::OFFER_TYPE_URL, offer)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;

    let mut stream = session
        .open_stream(cap_id, files::CONTENT_STREAM_TYPE_URL)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;
    let quic_stream_id = stream.stream_id();

    let start = files::encode_content_start(files::FileContentStart {
        transfer_id: transfer_id.to_vec(),
        quic_stream_id,
    });
    session
        .send_record(cap_id, files::CONTENT_START_TYPE_URL, start)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;

    let mut chunks = read_ahead(file);
    let mut bytes_done = 0u64;
    let mut last_emitted_bytes = 0u64;
    let mut last_emitted_at = Instant::now();

    while let Some(chunk) = chunks.recv().await {
        let chunk = chunk?;
        let n = chunk.len();
        stream
            .send
            .write_all(&chunk)
            .await
            .map_err(|e| FileError::RemoteFailed(e.to_string()))?;
        bytes_done += n as u64;
        if last_emitted_at.elapsed() >= PROGRESS_EMIT_INTERVAL {
            on_progress(bytes_done);
            last_emitted_bytes = bytes_done;
            last_emitted_at = Instant::now();
        }
    }
    if bytes_done != last_emitted_bytes {
        on_progress(bytes_done);
    }

    stream
        .send
        .finish()
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;

    let complete = files::encode_complete(files::FileComplete {
        transfer_id: transfer_id.to_vec(),
        sha256: sha256.to_vec(),
    });
    session
        .send_record(cap_id, files::COMPLETE_TYPE_URL, complete)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;

    Ok(())
}

fn spawn_inbound_stream_accepter(
    peer: PeerId,
    session: Session,
    cmd_tx: mpsc::Sender<Cmd>,
    clipboard: Option<crate::ClipboardHandle>,
) {
    tokio::spawn(async move {
        let image_slot = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        while let Ok(mut accepted) = session.accept_stream().await {
            if accepted.payload_type_url == anchor_sdk::clipboard::PNG_STREAM_TYPE_URL {
                if let (Some(handle), Ok(slot)) =
                    (clipboard.clone(), image_slot.clone().try_acquire_owned())
                {
                    tokio::spawn(async move {
                        let _slot = slot;
                        let read = async {
                            let mut header = [0; 44];
                            accepted.stream.recv.read_exact(&mut header).await.ok()?;
                            let (revision, size, digest) =
                                anchor_sdk::clipboard::parse_png_header(&header)?;
                            let mut png = vec![0; size];
                            accepted.stream.recv.read_exact(&mut png).await.ok()?;
                            if accepted.stream.recv.read(&mut [0]).await.ok()?.is_some()
                                || Sha256::digest(&png)[..] != digest
                            {
                                return None;
                            }
                            Some((revision, png))
                        };
                        if let Ok(Some((revision, png))) =
                            tokio::time::timeout(std::time::Duration::from_secs(120), read).await
                        {
                            let _ = handle
                                .receive_png_from_peer(peer, OperationId(revision), png)
                                .await;
                        }
                    });
                }
                continue;
            }
            if accepted.payload_type_url != files::CONTENT_STREAM_TYPE_URL {
                continue;
            }
            let quic_stream_id = accepted.stream.stream_id();
            let tx = cmd_tx.clone();
            tokio::spawn(async move {
                let (reading, mut stopped) = oneshot::channel();
                let opened = Cmd::StreamOpened {
                    peer,
                    quic_stream_id,
                    reading,
                };
                if tx.send(opened).await.is_err() {
                    return;
                }
                let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
                loop {
                    let read = tokio::select! {
                        // Leaving drops the stream, which tells the sender to stop.
                        _ = &mut stopped => return,
                        read = accepted.stream.recv.read(&mut buf) => read,
                    };
                    match read {
                        Ok(Some(0)) => continue,
                        Ok(Some(n)) => {
                            if tx
                                .send(Cmd::StreamChunk {
                                    peer,
                                    quic_stream_id,
                                    chunk: buf[..n].to_vec(),
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        Ok(None) => {
                            let _ = tx
                                .send(Cmd::StreamFinished {
                                    peer,
                                    quic_stream_id,
                                })
                                .await;
                            return;
                        }
                        Err(e) => {
                            let _ = tx
                                .send(Cmd::StreamFailed {
                                    peer,
                                    quic_stream_id,
                                    reason: e.to_string(),
                                })
                                .await;
                            return;
                        }
                    }
                }
            });
        }
    });
}

fn sanitize_file_name(name: &str) -> Option<String> {
    let base = Path::new(name).file_name()?.to_str()?.trim();
    if base.is_empty() || base == "." || base == ".." || base.contains('/') || base.contains('\\') {
        return None;
    }
    Some(base.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn files_over_the_limit_are_refused() {
        let check = |size| refusal(size, 5 * GIB, 0, 0, Some(100 * GIB));
        assert_eq!(check(0), None);
        assert_eq!(check(5 * GIB), None);
        assert!(check(5 * GIB + 1).unwrap().contains("5.1 GiB, over the 5 GiB limit"));
        assert!(check(u64::MAX).is_some());
    }

    #[test]
    fn files_that_do_not_fit_on_the_disk_are_refused() {
        let check = |size, on_disk, promised, free| refusal(size, 1024 * GIB, on_disk, promised, free);
        let free = Some(6 * GIB + DISK_RESERVE_BYTES);
        assert_eq!(check(6 * GIB, 0, 0, free), None);
        assert!(check(6 * GIB + 1, 0, 0, free).unwrap().contains("not enough disk space"));
        // Other transfers still need some of it.
        assert_eq!(check(4 * GIB, 0, 2 * GIB, free), None);
        assert!(check(4 * GIB, 0, 2 * GIB + 1, free).is_some());
        assert!(check(1, 0, u64::MAX, free).is_some());
        // Part of it is saved already.
        assert_eq!(check(8 * GIB, 2 * GIB, 0, free), None);
        assert_eq!(check(6 * GIB, 0, 0, None), None, "unknown free space");
        assert!(check(1, 0, 0, Some(0)).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn free_space_is_read_from_the_disk() {
        assert!(free_space(&std::env::temp_dir()).is_some());
        assert_eq!(free_space(Path::new("/no/such/folder")), None);
    }

    fn sink(folder: &Path, limit: u64) -> (InboundStreamSink, oneshot::Receiver<()>) {
        let (reading, stopped) = oneshot::channel();
        (InboundStreamSink::new(folder, &IdGen::new(), limit, reading), stopped)
    }

    #[test]
    fn a_stream_stops_when_it_has_too_much_data() {
        use oneshot::error::TryRecvError::{Closed, Empty};
        let dir = tempfile::tempdir().unwrap();
        let files = || std::fs::read_dir(dir.path()).unwrap().count();
        for offered in [true, false] {
            let (mut sink, mut stopped) = sink(dir.path(), if offered { 100 } else { 10 });
            sink.write_chunk(&[1; 6]);
            if offered {
                sink.set_offered_size(10);
            }
            sink.write_chunk(&[1; 4]);
            assert!(!sink.finished, "exactly full is fine");
            assert_eq!((files(), stopped.try_recv()), (1, Err(Empty)));
            sink.write_chunk(&[1]);
            let reason = sink.failed.clone().unwrap();
            assert!(reason.contains(if offered { "sender said" } else { "limit" }), "{reason}");
            assert_eq!((files(), stopped.try_recv()), (0, Err(Closed)));
            sink.write_chunk(&[1]);
            sink.finish();
            assert_eq!((files(), sink.final_sha256), (0, None));
        }
    }

    #[test]
    fn an_unfinished_file_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (mut sink, _stopped) = sink(dir.path(), 10);
        sink.write_chunk(&[1; 6]);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        drop(sink);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
