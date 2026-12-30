use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle};
use tokio::sync::{broadcast, watch};

use crate::types::IdGen;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationItem {
    pub id: u64,
    pub source_peer: PeerId,
    pub app_id: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub app_icon_png: Vec<u8>,
}

#[derive(Clone)]
pub struct NotificationsHandle {
    peers: PeersHandle,
    state_tx: watch::Sender<Vec<NotificationItem>>,
    state_rx: watch::Receiver<Vec<NotificationItem>>,
}

impl NotificationsHandle {
    pub fn spawn(peers: PeersHandle) -> Self {
        let (state_tx, state_rx) = watch::channel(Vec::new());

        peers.answer_capability(
            anchor_sdk::notifications::CAPABILITY_NAME,
            anchor_sdk::notifications::CAPABILITY_MAJOR,
        );
        let mut peer_events = peers.subscribe();
        let ev_tx = state_tx.clone();
        tokio::spawn(async move {
            let ids = IdGen::new();
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::notifications::POSTED_TYPE_URL => {
                        if let Ok(posted) = anchor_sdk::notifications::decode_posted(&payload) {
                            let item = NotificationItem {
                                id: ids.next(),
                                source_peer: peer,
                                app_id: posted.application_id,
                                app_name: posted.application_name,
                                title: posted.title,
                                body: posted.body,
                                timestamp_ms: posted.posted_at_unix_ms,
                                app_icon_png: if posted.app_icon_png.len() <= 65_536 {
                                    posted.app_icon_png
                                } else {
                                    Vec::new()
                                },
                            };
                            ev_tx.send_modify(|list| {
                                list.insert(0, item);
                                list.truncate(200);
                            });
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        Self {
            peers,
            state_tx,
            state_rx,
        }
    }

    pub fn list(&self, peer: Option<PeerId>) -> Vec<NotificationItem> {
        let all = self.state_rx.borrow();
        match peer {
            Some(p) => all.iter().filter(|n| n.source_peer == p).cloned().collect(),
            None => all.clone(),
        }
    }

    pub fn watch(&self) -> watch::Receiver<Vec<NotificationItem>> {
        self.state_rx.clone()
    }

    pub fn push(&self, item: NotificationItem) {
        self.state_tx.send_modify(|list| {
            list.insert(0, item);
            list.truncate(200);
        });
    }

    /// Send a `NotificationPosted` record over `anchor/2` QUIC to `peer`.
    pub async fn send_posted(
        &self,
        peer: PeerId,
        app_name: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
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
        let cid = session
            .open_capability(anchor_sdk::notifications::CAPABILITY_NAME, anchor_sdk::notifications::CAPABILITY_MAJOR)
            .await
            .map_err(|e| e.to_string())?;
        let payload = anchor_sdk::notifications::encode_posted(
            anchor_sdk::notifications::NotificationPosted {
                notification_id: format!("n-{}", session_gen.0),
                application_id: "org.anchor.app".into(),
                application_name: app_name.into(),
                title: title.into(),
                body: body.into(),
                posted_at_unix_ms: 0,
                actions: vec![],
                app_icon_png: vec![],
            },
        );
        session
            .send_record(cid, anchor_sdk::notifications::POSTED_TYPE_URL, payload)
            .await
            .map_err(|e| e.to_string())
    }

    pub fn dismiss(&self, id: u64) {
        self.state_tx.send_modify(|list| list.retain(|n| n.id != id));
    }

    pub fn clear(&self, peer: Option<PeerId>) {
        self.state_tx.send_modify(|list| match peer {
            Some(p) => list.retain(|n| n.source_peer != p),
            None => list.clear(),
        });
    }
}
