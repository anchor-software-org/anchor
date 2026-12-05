//! Shared over-the-wire `anchor/2` capability-open helper used by all Layer 3
//! feature actors so none of them duplicate `CapabilityOpen` -> `CapabilityOpened`
//! correlation boilerplate.

use std::{collections::HashMap, time::Duration};

use anchor_sdk::{PeerEvent, PeerId, PeersHandle, Session, SessionEvent, SessionGen};
use tokio::sync::broadcast;

pub(crate) async fn ensure_capability_open(
    peers: &PeersHandle,
    peer: PeerId,
    session_gen: SessionGen,
    session: &Session,
    capability_name: &str,
    capability_major: u32,
    cache: &mut HashMap<(PeerId, SessionGen), u64>,
) -> Result<u64, String> {
    if let Some(&cid) = cache.get(&(peer, session_gen)) {
        return Ok(cid);
    }
    let Some((ep_id, _)) = session
        .peer()
        .find_capability(None, capability_name, capability_major)
    else {
        return Err(format!("peer does not advertise {capability_name}@{capability_major}"));
    };
    let ep_id = ep_id.to_string();
    let mut wait_rx = peers.subscribe();
    let (req_id, cid) = session
        .request_capability_open(&ep_id, capability_name, capability_major)
        .await
        .map_err(|e| e.to_string())?;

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
                    return Err("peer disconnected".to_string());
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Err("event bus closed".to_string());
                }
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| "timed out waiting for CapabilityOpened".to_string())??;

    cache.insert((peer, session_gen), opened);
    Ok(opened)
}
