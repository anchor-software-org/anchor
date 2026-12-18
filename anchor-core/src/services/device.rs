//! Device control actor over `org.anchor.device@1` (Find My Phone / Remote Ring).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionGen};
use tokio::sync::{Mutex, broadcast, watch};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceState {
    /// Peers currently ringing. Set on outbound `ring_peer(peer, true, ...)` or
    /// inbound `DeviceRing { active: true }`, and cleared on `active: false` or
    /// peer disconnect.
    pub ringing_peers: HashSet<PeerId>,
    /// Most recent incoming `DeviceRing` record `(peer, active, reason)`.
    pub last_ring_event: Option<(PeerId, bool, String)>,
}

#[derive(Clone)]
pub struct DeviceHandle {
    peers: PeersHandle,
    open_outbound: Arc<Mutex<HashMap<(PeerId, SessionGen), u64>>>,
    state_tx: watch::Sender<DeviceState>,
    state_rx: watch::Receiver<DeviceState>,
}

impl DeviceHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (state_tx, state_rx) = watch::channel(DeviceState::default());
        let open_outbound = Arc::new(Mutex::new(HashMap::new()));

        let mut peer_events = peers.subscribe();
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
                                capability_session_id,
                                capability_name,
                                capability_major,
                                ..
                            },
                    }) if capability_name == anchor_sdk::device::CAPABILITY_NAME
                        && capability_major == anchor_sdk::device::CAPABILITY_MAJOR =>
                    {
                        // `ThemesHandle` sends `accept_capability_open`; record the
                        // peer-opened capability session id so outbound `DeviceRing`
                        // records reuse it (essential for Android peers that open
                        // capabilities on desktop without advertising endpoints).
                        ev_cache
                            .lock()
                            .await
                            .entry((peer, generation))
                            .or_insert(capability_session_id);
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::device::RING_TYPE_URL => {
                        if let Ok(ring) = anchor_sdk::device::decode_ring(&payload) {
                            ev_tx.send_modify(|s| {
                                if ring.active {
                                    s.ringing_peers.insert(peer);
                                } else {
                                    s.ringing_peers.remove(&peer);
                                }
                                s.last_ring_event = Some((peer, ring.active, ring.reason));
                            });
                        }
                    }
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        ev_cache.lock().await.remove(&(peer, generation));
                        ev_tx.send_modify(|s| {
                            s.ringing_peers.remove(&peer);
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

    pub fn state(&self) -> DeviceState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<DeviceState> {
        self.state_rx.clone()
    }

    pub fn is_ringing(&self, peer: PeerId) -> bool {
        self.state_rx.borrow().ringing_peers.contains(&peer)
    }

    /// Send a `DeviceRing` control record over `org.anchor.device@1` to start
    /// (`active = true`) or stop (`active = false`) ringing a connected peer.
    pub async fn ring_peer(
        &self,
        peer: PeerId,
        active: bool,
        reason: impl Into<String>,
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
            anchor_sdk::device::CAPABILITY_NAME,
            anchor_sdk::device::CAPABILITY_MAJOR,
            &mut cache,
        )
        .await?;
        drop(cache);
        let payload = anchor_sdk::device::encode_ring(anchor_sdk::device::DeviceRing {
            active,
            reason: reason.into(),
        });
        session
            .send_record(cid, anchor_sdk::device::RING_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())?;
        self.state_tx.send_modify(|s| {
            if active {
                s.ringing_peers.insert(peer);
            } else {
                s.ringing_peers.remove(&peer);
            }
        });
        Ok(())
    }
}
