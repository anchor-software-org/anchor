//! `FilesHandle`: real 0-RTT in-band `StreamHeader` file transfers over
//! `anchor/2` QUIC with `.anchor-incoming-*` staging and SHA-256 verification.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use anchor_sdk::{
    LinkPreference, PeerEvent, PeerId, PeersHandle, Session, SessionEvent, SessionGen, files,
};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::types::{IdGen, OperationId, OperationState};

/// Max file size accepted on a single in-band stream in this build (256 MiB).
const MAX_STREAM_FILE_BYTES: usize = 256 * 1024 * 1024;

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
        tokio::spawn(run_files_actor(peers, initial, cmd_rx, self_tx, state_tx));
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

async fn run_files_actor(
    peers: PeersHandle,
    mut state: FilesState,
    mut cmd_rx: mpsc::Receiver<Cmd>,
    self_tx: mpsc::Sender<Cmd>,
    state_tx: watch::Sender<FilesState>,
) {
    let ids = IdGen::new();
    let mut open_outbound: HashMap<(PeerId, SessionGen), u64> = HashMap::new();

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Cmd::SetSharedFolder(path) => {
                state.shared_folder = path;
                let _ = state_tx.send(state.clone());
            }
            Cmd::PeerConnected { peer, generation } => {
                // Spawn an inbound stream accept loop for this session so incoming
                // 0-RTT in-band file streams are received and verified automatically.
                if let Ok(Some((cur_gen, session))) =
                    peers.session_for(peer, LinkPreference::Fastest).await
                    && cur_gen == generation
                {
                    spawn_inbound_file_accepter(peer, session, self_tx.clone());
                }
            }
            Cmd::PeerDisconnected { peer, generation } => {
                open_outbound.remove(&(peer, generation));
            }
            Cmd::WireEvent {
                peer,
                generation,
                event,
            } => {
                if let SessionEvent::CapabilityOpenRequested {
                    request_id,
                    capability_session_id,
                    endpoint_id,
                    capability_name,
                    capability_major,
                } = event
                    && capability_name == files::CAPABILITY_NAME
                    && capability_major == files::CAPABILITY_MAJOR
                    && let Ok(Some((cur_gen, session))) =
                        peers.session_for(peer, LinkPreference::Fastest).await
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
                    let bytes = match std::fs::read(&path) {
                        Ok(b) => b,
                        Err(e) => {
                            state.transfers.insert(
                                0,
                                TransferRecord {
                                    id,
                                    peer,
                                    file_name,
                                    direction: TransferDirection::Send,
                                    size_bytes: 0,
                                    final_path: Some(path),
                                    state: OperationState::Failed {
                                        reason: e.to_string(),
                                    },
                                },
                            );
                            op_ids.push(id);
                            continue;
                        }
                    };
                    let sha256: [u8; 32] = Sha256::digest(&bytes).into();
                    let transfer_state =
                        match stream_file_to_peer(&session, cap_id, &file_name, &bytes, sha256)
                            .await
                        {
                            Ok(()) => OperationState::Completed,
                            Err(e) => OperationState::Failed {
                                reason: e.to_string(),
                            },
                        };

                    state.transfers.insert(
                        0,
                        TransferRecord {
                            id,
                            peer,
                            file_name,
                            direction: TransferDirection::Send,
                            size_bytes: bytes.len() as u64,
                            final_path: Some(path),
                            state: transfer_state,
                        },
                    );
                    op_ids.push(id);
                }
                let _ = state_tx.send(state.clone());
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

/// Wire layout on an in-band `files::OFFER_TYPE_URL` stream:
///   `[name_len: u16 BE][name UTF-8][sha256: 32 bytes][raw file bytes...]` -> FIN
/// Receiver replies `b"OK"` on success or `b"ERR"` on failure.
async fn stream_file_to_peer(
    session: &Session,
    cap_id: u64,
    file_name: &str,
    bytes: &[u8],
    sha256: [u8; 32],
) -> Result<(), FileError> {
    let name_bytes = file_name.as_bytes();
    let name_len = u16::try_from(name_bytes.len()).map_err(|_| FileError::InvalidFileName)?;
    let mut stream = session
        .open_stream(cap_id, files::OFFER_TYPE_URL)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;
    stream
        .send
        .write_all(&name_len.to_be_bytes())
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;
    stream
        .send
        .write_all(name_bytes)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;
    stream
        .send
        .write_all(&sha256)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;
    stream
        .send
        .write_all(bytes)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;
    stream
        .send
        .finish()
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;

    let ack = stream
        .recv
        .read_to_end(16)
        .await
        .map_err(|e| FileError::RemoteFailed(e.to_string()))?;
    if ack == b"OK" {
        Ok(())
    } else {
        Err(FileError::RemoteFailed("peer rejected file".into()))
    }
}

fn spawn_inbound_file_accepter(peer: PeerId, session: Session, cmd_tx: mpsc::Sender<Cmd>) {
    tokio::spawn(async move {
        while let Ok(mut accepted) = session.accept_stream().await {
            if accepted.payload_type_url != files::OFFER_TYPE_URL {
                continue;
            }
            let tx = cmd_tx.clone();
            tokio::spawn(async move {
                let mut len_buf = [0u8; 2];
                if accepted.stream.recv.read_exact(&mut len_buf).await.is_err() {
                    return;
                }
                let name_len = u16::from_be_bytes(len_buf) as usize;
                let mut name_buf = vec![0u8; name_len];
                if accepted.stream.recv.read_exact(&mut name_buf).await.is_err() {
                    return;
                }
                let Ok(file_name) = String::from_utf8(name_buf) else {
                    return;
                };
                let mut expected_sha256 = [0u8; 32];
                if accepted
                    .stream
                    .recv
                    .read_exact(&mut expected_sha256)
                    .await
                    .is_err()
                {
                    return;
                }
                let Ok(bytes) = accepted
                    .stream
                    .recv
                    .read_to_end(MAX_STREAM_FILE_BYTES)
                    .await
                else {
                    return;
                };
                let (reply_tx, reply_rx) = oneshot::channel();
                let _ = tx
                    .send(Cmd::ReceiveStaged {
                        peer,
                        file_name,
                        bytes,
                        expected_sha256,
                        reply: reply_tx,
                    })
                    .await;
                let ok = matches!(reply_rx.await, Ok(Ok(_)));
                let _ = accepted
                    .stream
                    .send
                    .write_all(if ok { b"OK" } else { b"ERR" })
                    .await;
                let _ = accepted.stream.send.finish();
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
