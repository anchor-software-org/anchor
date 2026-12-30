//! `FilesHandle`: real 0-RTT in-band `StreamHeader` file transfers over
//! `anchor/2` QUIC with `.anchor-incoming-*` staging and SHA-256 verification.

use std::{
    collections::{HashMap, HashSet},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anchor_sdk::{
    LinkPreference, PeerEvent, PeerId, PeersHandle, Session, SessionError, SessionEvent, SessionGen,
    files,
};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinSet,
};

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
/// Files of one batch sent at the same time.
const SENDING_AT_ONCE: usize = 4;
/// Chunks read ahead of the network.
const SEND_AHEAD: usize = 4;
/// Minimum time interval between live progress publications.
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(100);
/// How long an accepted file can go without its data starting.
const DATA_WAIT: Duration = Duration::from_secs(30);
/// Start of the name of a file that's still being received.
const PART_PREFIX: &str = ".anchor-part-";

/// One connection to a device. Stream ids repeat on the next one.
type Conn = (PeerId, SessionGen);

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
    /// Adds or updates a file being sent.
    SendUpdate(TransferRecord),
    SendsEnded {
        ids: Vec<OperationId>,
        reply: oneshot::Sender<Result<Vec<OperationId>, FileError>>,
    },
    ReceiveStaged {
        peer: PeerId,
        file_name: String,
        bytes: Vec<u8>,
        expected_sha256: [u8; 32],
        reply: oneshot::Sender<Result<(OperationId, PathBuf), FileError>>,
    },
    /// `DATA_WAIT` has passed since this offer was accepted.
    OfferWaited {
        conn: Conn,
        transfer_id: [u8; 16],
        op_id: OperationId,
    },
    StreamOpened {
        conn: Conn,
        quic_stream_id: u64,
        /// Dropped when no more data is wanted.
        reading: oneshot::Sender<()>,
    },
    StreamChunk {
        conn: Conn,
        quic_stream_id: u64,
        chunk: Vec<u8>,
    },
    StreamFinished {
        conn: Conn,
        quic_stream_id: u64,
    },
    StreamFailed {
        conn: Conn,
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
            staging_path: shared_folder
                .join(format!("{PART_PREFIX}{}-{}", std::process::id(), ids.next())),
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
            let file = std::fs::File::create(&self.staging_path)?;
            // Shows `remove_leftovers` that it's still in use.
            let _ = file.try_lock();
            self.file = Some(file);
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

/// Removes partial files left by an Anchor that was killed.
fn remove_leftovers(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let is_part = name.to_str().and_then(|n| n.strip_prefix(PART_PREFIX)).is_some_and(|id| {
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        });
        if is_part
            && entry.file_type().is_ok_and(|t| t.is_file())
            && let Ok(file) = std::fs::File::options().write(true).open(entry.path())
            && file.try_lock().is_ok()
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Moves `staged` into `folder` as `name`, or as `name (1)` and so on if that's taken.
fn save_as(staged: &Path, folder: &Path, name: &str) -> std::io::Result<PathBuf> {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let mut path = folder.join(name);
    for copy in 1u32.. {
        // Renaming replaces what's there, so the name is claimed first.
        match std::fs::File::create_new(&path) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                path = folder.join(format!("{stem} ({copy}){extension}"));
            }
            Err(e) => return Err(e),
        }
    }
    if let Err(e) = std::fs::rename(staged, &path) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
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
    conn: Conn,
    transfer_id: &[u8; 16],
    quic_stream_id: u64,
    pending_offers: &mut HashMap<(Conn, [u8; 16]), PendingFileOffer>,
    inbound_streams: &mut HashMap<(Conn, u64), InboundStreamSink>,
    stream_to_transfer: &mut HashMap<(Conn, u64), [u8; 16]>,
    transfer_to_stream: &mut HashMap<(Conn, [u8; 16]), u64>,
    state: &mut FilesState,
    state_tx: &watch::Sender<FilesState>,
) {
    let stream_ready = inbound_streams
        .get(&(conn, quic_stream_id))
        .is_some_and(|s| s.finished || s.failed.is_some());
    if !stream_ready || !pending_offers.contains_key(&(conn, *transfer_id)) {
        return;
    }
    let Some(offer) = pending_offers.remove(&(conn, *transfer_id)) else {
        return;
    };
    let Some(mut sink) = inbound_streams.remove(&(conn, quic_stream_id)) else {
        return;
    };
    stream_to_transfer.remove(&(conn, quic_stream_id));
    transfer_to_stream.remove(&(conn, *transfer_id));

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

    // Beside its partial file, as the folder in Settings may have changed since.
    let folder = sink.staging_path.parent().unwrap_or(&state.shared_folder);
    let saved = save_as(&sink.staging_path, folder, &offer.file_name);
    if let Some(rec) = state.transfers.iter_mut().find(|t| t.id == offer.op_id) {
        rec.size_bytes = sink.bytes_received;
        rec.bytes_done = sink.bytes_received;
        match saved {
            Ok(path) => {
                if let Some(name) = path.file_name() {
                    rec.file_name = name.to_string_lossy().into_owned();
                }
                rec.final_path = Some(path);
                rec.state = OperationState::Completed;
            }
            Err(e) => rec.state = OperationState::Failed { reason: e.to_string() },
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
    let ids = Arc::new(IdGen::new());
    let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();
    let mut pending_offers: HashMap<(Conn, [u8; 16]), PendingFileOffer> = HashMap::new();
    let mut inbound_streams: HashMap<(Conn, u64), InboundStreamSink> = HashMap::new();
    let mut stream_to_transfer: HashMap<(Conn, u64), [u8; 16]> = HashMap::new();
    let mut transfer_to_stream: HashMap<(Conn, [u8; 16]), u64> = HashMap::new();
    let mut refused: HashSet<(Conn, [u8; 16])> = HashSet::new();
    let mut refused_streams: HashSet<(Conn, u64)> = HashSet::new();
    // Their events can still be on the way.
    let mut ended: HashSet<Conn> = HashSet::new();
    remove_leftovers(&state.shared_folder);

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Cmd::SetSharedFolder(path) => {
                state.shared_folder = path;
                remove_leftovers(&state.shared_folder);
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
                        (peer, generation),
                        session,
                        self_tx.clone(),
                        clipboard.clone(),
                    );
                }
            }
            Cmd::PeerDisconnected { peer, generation } => {
                let conn = (peer, generation);
                ended.insert(conn);
                open_outbound.remove(&conn);
                pending_offers.retain(|(c, _), offer| {
                    if *c == conn
                        && let Some(rec) = state.transfers.iter_mut().find(|t| t.id == offer.op_id)
                    {
                        rec.state = OperationState::Failed {
                            reason: "peer disconnected".into(),
                        };
                    }
                    *c != conn
                });
                inbound_streams.retain(|(c, _), _| *c != conn);
                refused.retain(|(c, _)| *c != conn);
                refused_streams.retain(|(c, _)| *c != conn);
                stream_to_transfer.retain(|(c, _), _| *c != conn);
                transfer_to_stream.retain(|(c, _), _| *c != conn);
                let _ = state_tx.send(state.clone());
            }
            Cmd::OfferWaited { conn, transfer_id, op_id } => {
                let key = (conn, transfer_id);
                if pending_offers.get(&key).is_none_or(|offer| offer.op_id != op_id) {
                    continue;
                }
                let stream = transfer_to_stream.get(&key).copied();
                if stream.is_some_and(|sid| inbound_streams.contains_key(&(conn, sid))) {
                    continue;
                }
                // Behind other files on a slow connection.
                if inbound_streams.iter().any(|((c, _), sink)| *c == conn && !sink.finished) {
                    wait_for_data(self_tx.clone(), conn, transfer_id, op_id);
                    continue;
                }
                pending_offers.remove(&key);
                transfer_to_stream.remove(&key);
                if let Some(sid) = stream {
                    stream_to_transfer.remove(&(conn, sid));
                    refused_streams.insert((conn, sid));
                } else {
                    refused.insert(key);
                }
                if let Some(rec) = state.transfers.iter_mut().find(|t| t.id == op_id) {
                    rec.state = OperationState::Failed {
                        reason: "its data never arrived".into(),
                    };
                }
                let _ = state_tx.send(state.clone());
            }
            Cmd::StreamOpened {
                conn,
                quic_stream_id,
                reading,
            } => {
                if ended.contains(&conn) || refused_streams.remove(&(conn, quic_stream_id)) {
                    continue;
                }
                let limit = system.state().settings.max_receive_bytes();
                let mut sink = InboundStreamSink::new(&state.shared_folder, &ids, limit, reading);
                if let Some(tid) = stream_to_transfer.get(&(conn, quic_stream_id))
                    && let Some(offer) = pending_offers.get(&(conn, *tid))
                {
                    sink.set_offered_size(offer.size);
                }
                inbound_streams.insert((conn, quic_stream_id), sink);
            }
            Cmd::StreamChunk {
                conn,
                quic_stream_id,
                chunk,
            } => {
                // A stream that was stopped can still have data on the way.
                let Some(sink) = inbound_streams.get_mut(&(conn, quic_stream_id)) else {
                    continue;
                };
                sink.write_chunk(&chunk);

                if let Some(tid) = stream_to_transfer.get(&(conn, quic_stream_id)).copied()
                    && let Some(offer) = pending_offers.get(&(conn, tid))
                {
                    if sink.finished {
                        try_finalize_inbound_transfer(
                            conn,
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
                conn,
                quic_stream_id,
            } => {
                let Some(sink) = inbound_streams.get_mut(&(conn, quic_stream_id)) else {
                    continue;
                };
                sink.finish();
                if let Some(tid) = stream_to_transfer.get(&(conn, quic_stream_id)).copied() {
                    try_finalize_inbound_transfer(
                        conn,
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
                conn,
                quic_stream_id,
                reason,
            } => {
                let Some(sink) = inbound_streams.get_mut(&(conn, quic_stream_id)) else {
                    continue;
                };
                sink.fail(reason);
                if let Some(tid) = stream_to_transfer.get(&(conn, quic_stream_id)).copied() {
                    try_finalize_inbound_transfer(
                        conn,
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
            } if !ended.contains(&(peer, generation)) => match event {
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
                    let conn = (peer, generation);
                    open_outbound.insert(conn, capability_session_id);
                    if let Ok(offer) = files::decode_offer(&payload) {
                        let mut accepted = false;
                        if let Ok(tid) = <[u8; 16]>::try_from(offer.transfer_id.as_slice())
                            && !pending_offers.contains_key(&(conn, tid))
                        {
                            let sha256 = <[u8; 32]>::try_from(offer.sha256.as_slice());
                            let safe_name = sanitize_file_name(&offer.filename);
                            let op_id = OperationId(ids.next());
                            let received = |key: &(Conn, [u8; 16])| {
                                transfer_to_stream
                                    .get(key)
                                    .and_then(|sid| inbound_streams.get(&(key.0, *sid)))
                                    .map_or(0, |s| s.bytes_received)
                            };
                            let already_received = received(&(conn, tid));
                            let promised = pending_offers
                                .iter()
                                .map(|(key, offer)| offer.size.saturating_sub(received(key)))
                                .fold(0, u64::saturating_add);
                            let _ = std::fs::create_dir_all(&state.shared_folder);
                            let reason = if safe_name.is_none() || sha256.is_err() {
                                Some("its name or checksum isn't valid".into())
                            } else {
                                refusal(
                                    offer.byte_length,
                                    system.state().settings.max_receive_bytes(),
                                    already_received,
                                    promised,
                                    free_space(&state.shared_folder),
                                )
                            };
                            accepted = reason.is_none();
                            let file_name = safe_name.unwrap_or_else(|| "unnamed".into());

                            state.transfers.insert(
                                0,
                                TransferRecord {
                                    id: op_id,
                                    peer,
                                    file_name: file_name.clone(),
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
                                system.push_log(format!("files: refused {file_name}: {reason}"));
                                if let Some(sid) = transfer_to_stream.remove(&(conn, tid)) {
                                    stream_to_transfer.remove(&(conn, sid));
                                    if inbound_streams.remove(&(conn, sid)).is_none() {
                                        refused_streams.insert((conn, sid));
                                    }
                                } else {
                                    refused.insert((conn, tid));
                                }
                            } else {
                                pending_offers.insert(
                                    (conn, tid),
                                    PendingFileOffer {
                                        op_id,
                                        file_name,
                                        size: offer.byte_length,
                                        expected_sha256: sha256.unwrap_or_default(),
                                    },
                                );
                                wait_for_data(self_tx.clone(), conn, tid, op_id);
                                if let Some(sid) = transfer_to_stream.get(&(conn, tid)).copied() {
                                    if let Some(sink) = inbound_streams.get_mut(&(conn, sid)) {
                                        sink.set_offered_size(offer.byte_length);
                                    }
                                    try_finalize_inbound_transfer(
                                        conn,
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
                        let conn = (peer, generation);
                        let mut tid = [0u8; 16];
                        tid.copy_from_slice(&start.transfer_id);
                        if refused.remove(&(conn, tid)) {
                            let stream = (conn, start.quic_stream_id);
                            if inbound_streams.remove(&stream).is_none() {
                                refused_streams.insert(stream);
                            }
                            continue;
                        }
                        stream_to_transfer.insert((conn, start.quic_stream_id), tid);
                        transfer_to_stream.insert((conn, tid), start.quic_stream_id);

                        if let Some(offer) = pending_offers.get(&(conn, tid))
                            && let Some(sink) =
                                inbound_streams.get_mut(&(conn, start.quic_stream_id))
                        {
                            sink.set_offered_size(offer.size);
                            let op_id = offer.op_id;
                            let done = sink.bytes_received;
                            sink.last_emitted_bytes = done;
                            sink.last_emitted_at = Instant::now();
                            update_transfer_progress(&mut state, &state_tx, op_id, done);
                        }

                        try_finalize_inbound_transfer(
                            conn,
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

                // Apart from this loop, which has to keep answering devices meanwhile.
                let (tx, ids) = (self_tx.clone(), ids.clone());
                tokio::spawn(async move {
                    let sent: Vec<_> = paths.iter().map(|_| OperationId(ids.next())).collect();
                    let mut sending = JoinSet::new();
                    for (id, path) in sent.iter().copied().zip(paths) {
                        if sending.len() >= SENDING_AT_ONCE {
                            sending.join_next().await;
                        }
                        let (session, tx) = (session.clone(), tx.clone());
                        sending.spawn(async move { send_file(&session, cap_id, peer, id, path, &tx).await });
                    }
                    while sending.join_next().await.is_some() {}
                    let _ = tx.send(Cmd::SendsEnded { ids: sent, reply }).await;
                });
            }
            Cmd::SendUpdate(update) => {
                match state.transfers.iter_mut().find(|t| t.id == update.id) {
                    Some(rec) => *rec = update,
                    None => state.transfers.insert(0, update),
                }
                let _ = state_tx.send(state.clone());
            }
            Cmd::SendsEnded { ids, reply } => {
                let _ = reply.send(Ok(ids));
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

                let final_path = match save_as(&temp_path, &state.shared_folder, &safe_name) {
                    Ok(path) => path,
                    Err(e) => {
                        let _ = std::fs::remove_file(&temp_path);
                        let _ = reply.send(Err(FileError::Io(e)));
                        continue;
                    }
                };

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
            // From a connection that has ended.
            Cmd::WireEvent { .. } => {}
            Cmd::ClearHistory => {
                state.transfers.clear();
                let _ = state_tx.send(state.clone());
            }
        }
    }
}

/// Checks on an accepted offer after `DATA_WAIT`.
fn wait_for_data(tx: mpsc::Sender<Cmd>, conn: Conn, transfer_id: [u8; 16], op_id: OperationId) {
    tokio::spawn(async move {
        tokio::time::sleep(DATA_WAIT).await;
        let _ = tx.send(Cmd::OfferWaited { conn, transfer_id, op_id }).await;
    });
}

/// Sends one file, and reports how it's going to the service.
async fn send_file(
    session: &Session,
    cap_id: u64,
    peer: PeerId,
    id: OperationId,
    path: PathBuf,
    tx: &mpsc::Sender<Cmd>,
) {
    let mut rec = TransferRecord {
        id,
        peer,
        file_name: path.file_name().and_then(|n| n.to_str()).unwrap_or("unnamed").to_string(),
        direction: TransferDirection::Send,
        size_bytes: std::fs::metadata(&path).map_or(0, |m| m.len()),
        bytes_done: 0,
        final_path: Some(path.clone()),
        state: OperationState::Sent,
    };
    let _ = tx.send(Cmd::SendUpdate(rec.clone())).await;

    let hashed = tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(path)?;
        hash_file_streaming(&mut file).map(|(sha, size)| (file, sha, size))
    })
    .await
    .unwrap_or_else(|e| Err(std::io::Error::other(e)));

    let result = match hashed {
        Ok((file, sha256, size)) => {
            rec.size_bytes = size;
            let name = rec.file_name.clone();
            stream_file_to_peer(session, cap_id, &name, file, size, sha256, |done| {
                rec.bytes_done = done;
                let _ = tx.try_send(Cmd::SendUpdate(rec.clone()));
            })
            .await
        }
        Err(e) => Err(e.into()),
    };
    rec.state = match result {
        Ok(()) => {
            rec.bytes_done = rec.size_bytes;
            OperationState::Completed
        }
        Err(e) => OperationState::Failed { reason: e.to_string() },
    };
    let _ = tx.send(Cmd::SendUpdate(rec)).await;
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
    conn: Conn,
    session: Session,
    cmd_tx: mpsc::Sender<Cmd>,
    clipboard: Option<crate::ClipboardHandle>,
) {
    tokio::spawn(async move {
        let image_slot = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        loop {
            let mut accepted = match session.accept_stream().await {
                Ok(accepted) => accepted,
                Err(SessionError::Connection(_)) => break,
                // Only that stream is broken.
                Err(_) => continue,
            };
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
                                .receive_png_from_peer(conn.0, OperationId(revision), png)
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
                    conn,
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
                                    conn,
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
                                    conn,
                                    quic_stream_id,
                                })
                                .await;
                            return;
                        }
                        Err(e) => {
                            let _ = tx
                                .send(Cmd::StreamFailed {
                                    conn,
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
    use std::{
        collections::{BTreeMap, VecDeque},
        sync::LazyLock,
    };

    use proptest::prelude::*;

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

    #[test]
    fn a_taken_name_gets_a_number() {
        let dir = tempfile::tempdir().unwrap();
        let save = |name: &str| {
            let staged = dir.path().join("staged");
            std::fs::write(&staged, "new").unwrap();
            save_as(&staged, dir.path(), name).unwrap().file_name().unwrap().to_str().unwrap().to_string()
        };
        for name in ["photo.jpg", "notes", ".env"] {
            std::fs::write(dir.path().join(name), "mine").unwrap();
        }
        assert_eq!(save("photo.jpg"), "photo (1).jpg");
        assert_eq!(save("photo.jpg"), "photo (2).jpg");
        assert_eq!(save("notes"), "notes (1)");
        assert_eq!(save(".env"), ".env (1)");
        assert_eq!(save("new.txt"), "new.txt");
        assert_eq!(std::fs::read(dir.path().join("photo.jpg")).unwrap(), b"mine");
        assert_eq!(std::fs::read(dir.path().join("photo (2).jpg")).unwrap(), b"new");
    }

    #[test]
    fn only_unused_partial_files_are_cleaned_up() {
        let dir = tempfile::tempdir().unwrap();
        let (mut receiving, _stopped) = sink(dir.path(), 10);
        receiving.write_chunk(&[1; 6]);
        let kept = [".anchor-part-", ".anchor-part-notes", ".anchor-part-5.txt", "photo.jpg"];
        for name in kept.iter().chain(&[".anchor-part-5", ".anchor-part-812-5"]) {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        remove_leftovers(dir.path());
        assert!(receiving.staging_path.exists(), "still being received");
        assert!(kept.iter().all(|name| dir.path().join(name).exists()));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), kept.len() + 1);
    }

    /// The first device has two connections, as it does while it reconnects.
    const CONNS: [Conn; 3] =
        [(PeerId([1; 32]), SessionGen(1)), (PeerId([1; 32]), SessionGen(2)), (PeerId([2; 32]), SessionGen(3))];

    /// One file as a sender offers it, and what then goes wrong, if anything.
    #[derive(Clone, Debug)]
    struct Sent {
        conn: usize,
        name: u8,
        chunks: Vec<u16>,
        fault: Fault,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Fault {
        None,
        /// More or less data than offered.
        Longer,
        Shorter,
        Damaged,
        OverLimit,
        /// The stream breaks before its end.
        Broken,
        /// The data never starts.
        NoStream,
        BadName,
    }

    fn sent() -> impl Strategy<Value = Sent> {
        let fault = prop_oneof![
            4 => Just(Fault::None),
            1 => Just(Fault::Longer),
            1 => Just(Fault::Shorter),
            1 => Just(Fault::Damaged),
            1 => Just(Fault::OverLimit),
            1 => Just(Fault::Broken),
            1 => Just(Fault::NoStream),
            1 => Just(Fault::BadName),
        ];
        (0..CONNS.len(), 0u8..3, prop::collection::vec(1u16..2000, 0..5), fault)
            .prop_map(|(conn, name, chunks, fault)| Sent { conn, name, chunks, fault })
    }

    impl Sent {
        fn name(&self) -> String {
            if self.fault == Fault::BadName { "..".into() } else { format!("{}.bin", self.name) }
        }

        /// Different for every file, so mixed up data is noticed.
        fn data(&self, index: usize) -> Vec<Vec<u8>> {
            let mut next = index as u8;
            self.chunks
                .iter()
                .map(|len| {
                    (0..*len)
                        .map(|_| {
                            next = next.wrapping_mul(5).wrapping_add(index as u8 * 2 + 1);
                            next
                        })
                        .collect()
                })
                .collect()
        }

        /// The records and the stream arrive separately, each in its own order.
        fn events(&self, index: usize, quic_stream_id: u64) -> [VecDeque<Cmd>; 2] {
            let conn = CONNS[self.conn];
            let data = self.data(index);
            let whole = data.concat();
            let mut sha256 = Sha256::digest(&whole).to_vec();
            let size = whole.len() as u64;
            let byte_length = match self.fault {
                Fault::Longer => size.saturating_sub(1),
                Fault::Shorter => size + 1,
                Fault::OverLimit => 6 * GIB,
                _ => size,
            };
            match self.fault {
                Fault::Damaged => sha256[0] ^= 1,
                Fault::Shorter => sha256 = Sha256::digest([&whole[..], &[0]].concat()).to_vec(),
                _ => {}
            }
            let record = |type_url: &str, payload| Cmd::WireEvent {
                peer: conn.0,
                generation: conn.1,
                event: SessionEvent::CapabilityRecord {
                    capability_session_id: 1,
                    type_url: type_url.into(),
                    payload,
                },
            };
            let transfer_id = vec![index as u8; 16];
            let mut records = VecDeque::from([
                record(
                    files::OFFER_TYPE_URL,
                    files::encode_offer(files::FileOffer {
                        transfer_id: transfer_id.clone(),
                        filename: self.name(),
                        mime_type: String::new(),
                        byte_length,
                        sha256,
                    }),
                ),
                record(
                    files::CONTENT_START_TYPE_URL,
                    files::encode_content_start(files::FileContentStart { transfer_id, quic_stream_id }),
                ),
            ]);
            if self.fault == Fault::NoStream {
                records.truncate(1);
                return [records, VecDeque::new()];
            }
            let mut stream = VecDeque::from([Cmd::StreamOpened {
                conn,
                quic_stream_id,
                reading: oneshot::channel().0,
            }]);
            stream.extend(data.into_iter().map(|chunk| Cmd::StreamChunk { conn, quic_stream_id, chunk }));
            stream.push_back(if self.fault == Fault::Broken {
                Cmd::StreamFailed { conn, quic_stream_id, reason: "broken".into() }
            } else {
                Cmd::StreamFinished { conn, quic_stream_id }
            });
            [records, stream]
        }

        fn is_good(&self) -> bool {
            match self.fault {
                Fault::None => true,
                // There's nothing to leave out of an empty file.
                Fault::Longer => self.chunks.is_empty(),
                _ => false,
            }
        }
    }

    static NETWORK: LazyLock<(tokio::runtime::Runtime, PeersHandle)> = LazyLock::new(|| {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
        let _guard = rt.enter();
        let peers = PeersHandle::start(anchor_sdk::EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity: anchor_sdk::EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem()),
            session_identity: anchor_sdk::SessionIdentity {
                node_id: [9; 32],
                display_name: "test".into(),
                device_kind: 1,
                endpoints: Vec::new(),
            },
        })
        .unwrap();
        drop(_guard);
        (rt, peers)
    });

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        /// Whatever arrives, in whatever order, and whenever a device disconnects:
        /// 1. A file listed as received is there, and is what was sent.
        /// 2. Nothing else is there: no partial, damaged or refused files.
        /// 3. Files that were already there don't change, and received ones don't replace each other.
        /// 4. A good file arrives, whatever happens to the others.
        /// 5. Every transfer ends, without waiting for the device to disconnect.
        #[test]
        fn received_files_are_whole_and_nothing_else_is_left(
            files in prop::collection::vec(sent(), 1..6),
            order in prop::collection::vec(any::<u8>(), 60),
            disconnects in prop::collection::vec(prop::option::of(0usize..40), CONNS.len()),
        ) {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("0.bin"), "mine").unwrap();
            std::fs::write(dir.path().join(".anchor-part-5"), "left by a crash").unwrap();
            let (rt, peers) = &*NETWORK;
            let (listed, good_arrived, found_before) = rt.block_on(async {
                let handle = FilesHandle::spawn(peers.clone(), dir.path().into());
                let mut lanes: Vec<_> = files
                    .iter()
                    .enumerate()
                    .flat_map(|(i, f)| {
                        // Stream ids repeat on every connection.
                        let stream = files[..i].iter().filter(|other| other.conn == f.conn).count() as u64 * 4;
                        f.events(i, stream).map(|events| (i, events))
                    })
                    .collect();
                let mut offered = Vec::new();
                let mut connected = [true; CONNS.len()];
                let mut step = 0;
                loop {
                    for (conn, at) in disconnects.iter().enumerate() {
                        if *at == Some(step) {
                            connected[conn] = false;
                            handle.disconnect(conn).await;
                            // Records stop with the connection. A stream can still have data on the way.
                            for (i, events) in &mut lanes {
                                if files[*i].conn == conn && matches!(events.front(), Some(Cmd::WireEvent { .. })) {
                                    events.clear();
                                }
                            }
                        }
                    }
                    lanes.retain(|(_, events)| !events.is_empty());
                    if lanes.is_empty() {
                        break;
                    }
                    let lane = order[step % order.len()] as usize % lanes.len();
                    let (i, events) = &mut lanes[lane];
                    let event = events.pop_front().unwrap();
                    if matches!(&event, Cmd::WireEvent { event: SessionEvent::CapabilityRecord { type_url, .. }, .. } if type_url == files::OFFER_TYPE_URL) {
                        offered.push(*i);
                    }
                    let _ = handle.cmd_tx.send(event).await;
                    step += 1;
                }
                handle.settle().await;
                for (i, record) in offered.iter().zip(handle.state().transfers.into_iter().rev()) {
                    let (conn, transfer_id) = (CONNS[files[*i].conn], [*i as u8; 16]);
                    let _ = handle.cmd_tx.send(Cmd::OfferWaited { conn, transfer_id, op_id: record.id }).await;
                }
                handle.settle().await;
                let records = |state: FilesState| offered.iter().copied().zip(state.transfers.into_iter().rev()).collect::<Vec<_>>();
                let before = records(handle.state());
                let good_arrived: Vec<_> = files
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.is_good() && connected[f.conn])
                    .map(|(i, _)| (i, before.iter().any(|(j, r)| i == *j && r.state == OperationState::Completed)))
                    .collect();
                let found_before = contents(dir.path());
                for conn in (0..CONNS.len()).filter(|conn| connected[*conn]) {
                    handle.disconnect(conn).await;
                }
                handle.settle().await;
                (before, good_arrived, found_before)
            });

            let mut expected = BTreeMap::from([(dir.path().join("0.bin"), b"mine".to_vec())]);
            for (i, record) in &listed {
                match &record.state {
                    OperationState::Completed => {
                        prop_assert!(files[*i].is_good(), "{:?} was received", files[*i]);
                        let path = record.final_path.clone().unwrap();
                        let taken = expected.insert(path, files[*i].data(*i).concat());
                        prop_assert!(taken.is_none(), "{} replaced another file", record.file_name);
                    }
                    OperationState::Failed { .. } => {}
                    state => prop_assert!(false, "{} never ended: {state:?}", record.file_name),
                }
            }
            for (i, arrived) in good_arrived {
                prop_assert!(arrived, "good file {i} didn't arrive");
            }
            for found in [found_before, contents(dir.path())] {
                prop_assert!(found == expected, "found {:?}, expected {:?}", found.keys(), expected.keys());
            }
        }
    }

    fn contents(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        std::fs::read_dir(folder)
            .unwrap()
            .map(|f| f.unwrap().path())
            .map(|path| (path.clone(), std::fs::read(path).unwrap()))
            .collect()
    }

    impl FilesHandle {
        async fn disconnect(&self, conn: usize) {
            let (peer, generation) = CONNS[conn];
            let event = Cmd::PeerDisconnected { peer, generation };
            let _ = self.cmd_tx.send(event).await;
        }

        /// Waits until everything sent so far is handled.
        async fn settle(&self) {
            let _ = self.send_files(PeerId([0; 32]), Vec::new()).await;
        }
    }
}
