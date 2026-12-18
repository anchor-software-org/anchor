use std::collections::HashMap;

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionGen};
use tokio::sync::{broadcast, watch};

const MAX_SYNCED_THEMES: usize = 64;
const MAX_THEME_JSON_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenUrlEvent {
    pub peer: PeerId,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncedThemeEntry {
    pub id: String,
    pub name: String,
    pub json: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteThemeCatalog {
    pub themes: Vec<SyncedThemeEntry>,
    pub active_theme_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemesState {
    pub local_catalog: Vec<SyncedThemeEntry>,
    pub local_active_id: String,
    pub remote_by_peer: HashMap<PeerId, RemoteThemeCatalog>,
    pub received_revision: u64,
}

#[derive(Clone)]
pub struct ThemesHandle {
    peers: PeersHandle,
    open_outbound: std::sync::Arc<tokio::sync::Mutex<HashMap<(PeerId, SessionGen), u64>>>,
    state_tx: watch::Sender<ThemesState>,
    state_rx: watch::Receiver<ThemesState>,
    open_url_tx: broadcast::Sender<OpenUrlEvent>,
}

impl ThemesHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (state_tx, state_rx) = watch::channel(ThemesState::default());
        let (open_url_tx, _) = broadcast::channel(64);
        let open_outbound = std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::new()));

        let mut peer_events = peers.subscribe();
        let ev_peers = peers.clone();
        let ev_tx = state_tx.clone();
        let ev_rx = state_rx.clone();
        let ev_cache = open_outbound.clone();
        let ev_open_url_tx = open_url_tx.clone();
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
                    }) if capability_name == anchor_sdk::device::CAPABILITY_NAME
                        && capability_major == anchor_sdk::device::CAPABILITY_MAJOR =>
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

                            // Push our local theme catalog to the peer as soon as
                            // `org.anchor.device@1` is established.
                            let snapshot = ev_rx.borrow().clone();
                            if !snapshot.local_catalog.is_empty() {
                                let payload = encode_catalog(&snapshot);
                                let _ = session
                                    .send_record(
                                        capability_session_id,
                                        anchor_sdk::device::THEME_CATALOG_TYPE_URL,
                                        payload,
                                    )
                                    .await;
                            }
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::device::THEME_CATALOG_TYPE_URL => {
                        if let Ok(catalog) = anchor_sdk::device::decode_theme_catalog(&payload) {
                            let themes: Vec<SyncedThemeEntry> = catalog
                                .themes
                                .into_iter()
                                .take(MAX_SYNCED_THEMES)
                                .filter(|e| {
                                    !e.id.is_empty()
                                        && e.id.len() <= 64
                                        && e.name.len() <= 64
                                        && !e.json.is_empty()
                                        && e.json.len() <= MAX_THEME_JSON_BYTES
                                })
                                .map(|e| SyncedThemeEntry {
                                    id: e.id,
                                    name: e.name,
                                    json: e.json,
                                })
                                .collect();
                            ev_tx.send_modify(|s| {
                                s.remote_by_peer.insert(
                                    peer,
                                    RemoteThemeCatalog {
                                        themes,
                                        active_theme_id: catalog.active_theme_id,
                                    },
                                );
                                s.received_revision = s.received_revision.saturating_add(1);
                            });
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::device::OPEN_URL_TYPE_URL => {
                        if let Ok(url) = anchor_sdk::device::decode_validated_open_url(&payload) {
                            let _ = ev_open_url_tx.send(OpenUrlEvent { peer, url });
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
            open_url_tx,
        }
    }

    pub fn subscribe_open_url(&self) -> broadcast::Receiver<OpenUrlEvent> {
        self.open_url_tx.subscribe()
    }

    pub async fn send_open_url(&self, peer: PeerId, url: String) -> Result<(), String> {
        let payload = anchor_sdk::device::encode_open_url(&url)?;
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
        session
            .send_record(cid, anchor_sdk::device::OPEN_URL_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())
    }

    pub fn state(&self) -> ThemesState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<ThemesState> {
        self.state_rx.clone()
    }

    pub fn set_local_catalog(&self, themes: Vec<SyncedThemeEntry>, active_theme_id: String) {
        self.state_tx.send_modify(|s| {
            s.local_catalog = themes;
            s.local_active_id = active_theme_id;
        });
    }

    pub async fn push_catalog_to_peer(&self, peer: PeerId) -> Result<(), String> {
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
        let snapshot = self.state_rx.borrow().clone();
        let payload = encode_catalog(&snapshot);
        session
            .send_record(cid, anchor_sdk::device::THEME_CATALOG_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn push_catalog_to_all(&self) -> usize {
        let peers = self.peers.peers();
        let mut sent = 0usize;
        for peer in peers {
            if matches!(
                peer.connection,
                anchor_sdk::PeerConnectionState::Connected { .. }
            ) && self.push_catalog_to_peer(peer.id).await.is_ok()
            {
                sent += 1;
            }
        }
        sent
    }
}

fn encode_catalog(state: &ThemesState) -> Vec<u8> {
    anchor_sdk::device::encode_theme_catalog(anchor_sdk::device::ThemeCatalog {
        themes: state
            .local_catalog
            .iter()
            .take(MAX_SYNCED_THEMES)
            .map(|e| anchor_sdk::device::ThemeEntry {
                id: e.id.clone(),
                name: e.name.clone(),
                json: e.json.clone(),
            })
            .collect(),
        active_theme_id: state.local_active_id.clone(),
    })
}
