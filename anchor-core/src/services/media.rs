use std::collections::HashMap;
use std::time::Instant;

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
    pub position_ms: u64,
    pub duration_ms: u64,
    pub updated_at: Option<Instant>,
    pub artwork_jpeg: Vec<u8>,
}

impl MediaTrack {
    /// Compute the live playback position at `now`.
    ///
    /// While `playing` is true and `updated_at` is recorded, advances
    /// `position_ms` by the elapsed monotonic time since `updated_at`.
    /// While paused/stopped (or without an anchor timestamp), freezes at
    /// `position_ms`. When `duration_ms > 0`, clamps the result to `duration_ms`.
    pub fn effective_position_ms(&self, now: Instant) -> u64 {
        let raw = if self.playing {
            let elapsed_ms = self.updated_at.map_or(0, |t| {
                now.saturating_duration_since(t)
                    .as_millis()
                    .min(u64::MAX as u128) as u64
            });
            self.position_ms.saturating_add(elapsed_ms)
        } else {
            self.position_ms
        };
        if self.duration_ms > 0 {
            raw.min(self.duration_ms)
        } else {
            raw
        }
    }

    /// Normalized `[0.0, 1.0]` playback progress fraction at `now`.
    pub fn progress_fraction(&self, now: Instant) -> f32 {
        if self.duration_ms == 0 {
            return 0.0;
        }
        (self.effective_position_ms(now) as f32 / self.duration_ms as f32).clamp(0.0, 1.0)
    }

    /// Compare all track fields except live position / anchor timestamp.
    pub fn metadata_eq(&self, other: &Self) -> bool {
        self.title == other.title
            && self.artist == other.artist
            && self.album == other.album
            && self.playing == other.playing
            && self.duration_ms == other.duration_ms
            && self.artwork_jpeg == other.artwork_jpeg
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaState {
    pub local: Option<MediaTrack>,
    pub remote_by_peer: HashMap<PeerId, MediaTrack>,
}

impl MediaState {
    /// Returns true if any local or remote track is currently playing.
    pub fn has_playing(&self) -> bool {
        self.local.as_ref().is_some_and(|t| t.playing)
            || self.remote_by_peer.values().any(|t| t.playing)
    }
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
                            let now = Instant::now();
                            ev_tx.send_modify(|s| {
                                if ms.title.is_empty() && ms.artist.is_empty() && !ms.playing {
                                    s.remote_by_peer.remove(&peer);
                                } else {
                                    s.remote_by_peer.insert(
                                        peer,
                                        MediaTrack {
                                            title: ms.title,
                                            artist: ms.artist,
                                            album: ms.album,
                                            playing: ms.playing,
                                            position_ms: ms.position_ms,
                                            duration_ms: ms.duration_ms,
                                            updated_at: Some(now),
                                            artwork_jpeg: if ms.artwork_jpeg.len() <= 262_144 {
                                                ms.artwork_jpeg
                                            } else {
                                                Vec::new()
                                            },
                                        },
                                    );
                                }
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

    pub fn update_local(&self, track: Option<MediaTrack>) {
        self.state_tx.send_modify(|s| {
            s.local = track;
        });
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
        let position_ms = track.effective_position_ms(Instant::now());
        let payload = anchor_sdk::media::encode_state(anchor_sdk::media::MediaState {
            playing: track.playing,
            title: track.title,
            artist: track.artist,
            album: track.album,
            position_ms,
            duration_ms: track.duration_ms,
            artwork_jpeg: track.artwork_jpeg,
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

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn sample_track(playing: bool, position_ms: u64, duration_ms: u64, updated_at: Option<Instant>) -> MediaTrack {
        MediaTrack {
            title: "Time".into(),
            artist: "Pink Floyd".into(),
            album: "DSOTM".into(),
            playing,
            position_ms,
            duration_ms,
            updated_at,
            artwork_jpeg: Vec::new(),
        }
    }

    #[test]
    fn effective_position_interpolates_every_second_while_playing() {
        let t0 = Instant::now();
        let track = sample_track(true, 10_000, 180_000, Some(t0));

        assert_eq!(track.effective_position_ms(t0), 10_000);
        assert_eq!(
            track.effective_position_ms(t0 + Duration::from_secs(1)),
            11_000
        );
        assert_eq!(
            track.effective_position_ms(t0 + Duration::from_secs(2)),
            12_000
        );
        assert_eq!(
            track.effective_position_ms(t0 + Duration::from_millis(5_250)),
            15_250
        );
    }

    #[test]
    fn effective_position_freezes_while_paused() {
        let t0 = Instant::now();
        let paused = sample_track(false, 42_500, 180_000, Some(t0));

        assert_eq!(paused.effective_position_ms(t0), 42_500);
        assert_eq!(
            paused.effective_position_ms(t0 + Duration::from_secs(1)),
            42_500
        );
        assert_eq!(
            paused.effective_position_ms(t0 + Duration::from_secs(30)),
            42_500
        );
    }

    #[test]
    fn effective_position_clamps_at_duration_and_allows_unknown_duration() {
        let t0 = Instant::now();
        let near_end = sample_track(true, 178_000, 180_000, Some(t0));
        assert_eq!(
            near_end.effective_position_ms(t0 + Duration::from_secs(1)),
            179_000
        );
        assert_eq!(
            near_end.effective_position_ms(t0 + Duration::from_secs(10)),
            180_000
        );
        assert_eq!(near_end.progress_fraction(t0 + Duration::from_secs(10)), 1.0);

        let paused_over = sample_track(false, 200_000, 180_000, Some(t0));
        assert_eq!(paused_over.effective_position_ms(t0), 180_000);

        // Live stream / unknown duration (duration_ms == 0) is not clamped to 0.
        let live = sample_track(true, 5_000, 0, Some(t0));
        assert_eq!(
            live.effective_position_ms(t0 + Duration::from_secs(3)),
            8_000
        );
        assert_eq!(live.progress_fraction(t0 + Duration::from_secs(3)), 0.0);
    }

    #[test]
    fn effective_position_snaps_cleanly_on_seek_or_fresh_update() {
        let t0 = Instant::now();
        let before_seek = sample_track(true, 30_000, 240_000, Some(t0));
        assert_eq!(
            before_seek.effective_position_ms(t0 + Duration::from_secs(4)),
            34_000
        );

        // Fresh wire update arrives at t1 after user seeks backward to 12s.
        let t1 = t0 + Duration::from_secs(4);
        let after_seek = sample_track(true, 12_000, 240_000, Some(t1));
        assert_eq!(after_seek.effective_position_ms(t1), 12_000);
        assert_eq!(
            after_seek.effective_position_ms(t1 + Duration::from_secs(1)),
            13_000
        );

        // Subsequent forward seek to 2:00 at t2.
        let t2 = t1 + Duration::from_secs(2);
        let after_forward_seek = sample_track(true, 120_000, 240_000, Some(t2));
        assert_eq!(after_forward_seek.effective_position_ms(t2), 120_000);
        assert_eq!(
            after_forward_seek.effective_position_ms(t2 + Duration::from_secs(1)),
            121_000
        );
    }

    #[test]
    fn media_state_has_playing_tracks_local_and_remote() {
        let mut state = MediaState::default();
        assert!(!state.has_playing());

        state.local = Some(sample_track(false, 0, 100_000, None));
        assert!(!state.has_playing());

        state.remote_by_peer.insert(
            PeerId([7u8; 32]),
            sample_track(true, 1_000, 100_000, Some(Instant::now())),
        );
        assert!(state.has_playing());
    }
}
