use std::collections::HashMap;

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionGen};
use tokio::sync::{broadcast, watch};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaTarget {
    Local,
    Peer(PeerId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaTrack {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub artwork_jpeg: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaState {
    pub local: Option<MediaTrack>,
    pub remote_by_peer: HashMap<PeerId, MediaTrack>,
}

#[derive(Clone)]
pub struct MediaHandle {
    peers: PeersHandle,
    open_outbound: std::sync::Arc<tokio::sync::Mutex<HashMap<(PeerId, SessionGen), u64>>>,
    state_tx: watch::Sender<MediaState>,
    state_rx: watch::Receiver<MediaState>,
}

impl MediaHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (state_tx, state_rx) = watch::channel(MediaState::default());
        let open_outbound = std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::new()));

        let mut peer_events = peers.subscribe();
        let ev_peers = peers.clone();
        let ev_tx = state_tx.clone();
        let ev_cache = open_outbound.clone();
        tokio::spawn(async move {
            loop {
                match peer_events.recv().await {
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
                    }) if capability_name == anchor_sdk::media::CAPABILITY_NAME
                        && capability_major == anchor_sdk::media::CAPABILITY_MAJOR =>
                    {
                        if let Ok(Some((cur_gen, session))) =
                            ev_peers.session_for(peer, LinkPreference::Fastest).await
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
                            ev_cache
                                .lock()
                                .await
                                .entry((peer, generation))
                                .or_insert(capability_session_id);
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::media::STATE_TYPE_URL => {
                        if let Ok(ms) = anchor_sdk::media::decode_state(&payload) {
                            ev_tx.send_modify(|s| {
                                s.remote_by_peer.insert(
                                    peer,
                                    MediaTrack {
                                        title: ms.title,
                                        artist: ms.artist,
                                        album: ms.album,
                                        playing: ms.playing,
                                        artwork_jpeg: if ms.artwork_jpeg.len() <= 262_144 {
                                            ms.artwork_jpeg
                                        } else {
                                            Vec::new()
                                        },
                                    },
                                );
                            });
                        }
                    }
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        ev_cache.lock().await.remove(&(peer, generation));
                        ev_tx.send_modify(|s| {
                            s.remote_by_peer.remove(&peer);
                        });
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        Self {
            peers,
            open_outbound,
            state_tx,
            state_rx,
        }
    }

    pub fn state(&self) -> MediaState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<MediaState> {
        self.state_rx.clone()
    }

    pub fn update_remote(&self, peer: PeerId, track: Option<MediaTrack>) {
        self.state_tx.send_modify(|s| match track {
            Some(t) => {
                s.remote_by_peer.insert(peer, t);
            }
            None => {
                s.remote_by_peer.remove(&peer);
            }
        });
    }

    pub async fn publish_state(&self, peer: PeerId, track: MediaTrack) -> Result<(), String> {
        let Some((session_gen, session)) = self
            .peers
            .session_for(peer, LinkPreference::Fastest)
            .await
            .ok()
            .flatten()
        else {
            return Err("peer not connected".into());
        };
        let mut cache = self.open_outbound.lock().await;
        let cid = crate::wire::ensure_capability_open(
            &self.peers,
            peer,
            session_gen,
            &session,
            anchor_sdk::media::CAPABILITY_NAME,
            anchor_sdk::media::CAPABILITY_MAJOR,
            &mut cache,
        )
        .await?;
        drop(cache);
        let payload = anchor_sdk::media::encode_state(anchor_sdk::media::MediaState {
            playing: track.playing,
            title: track.title,
            artist: track.artist,
            album: track.album,
            artwork_jpeg: track.artwork_jpeg,
            ..Default::default()
        });
        session
            .send_record(cid, anchor_sdk::media::STATE_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn send_command(
        &self,
        peer: PeerId,
        kind: anchor_sdk::v2::capabilities::media::MediaCommandKind,
    ) -> Result<(), String> {
        let Some((session_gen, session)) = self
            .peers
            .session_for(peer, LinkPreference::Fastest)
            .await
            .ok()
            .flatten()
        else {
            return Err("peer not connected".into());
        };
        let mut cache = self.open_outbound.lock().await;
        let cid = crate::wire::ensure_capability_open(
            &self.peers,
            peer,
            session_gen,
            &session,
            anchor_sdk::media::CAPABILITY_NAME,
            anchor_sdk::media::CAPABILITY_MAJOR,
            &mut cache,
        )
        .await?;
        drop(cache);
        let payload = anchor_sdk::media::encode_command(anchor_sdk::media::MediaCommand {
            kind: kind as i32,
            ..Default::default()
        });
        session
            .send_record(cid, anchor_sdk::media::COMMAND_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())
    }
}
