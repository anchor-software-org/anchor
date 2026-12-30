//! Opens a capability and remembers its session ID, for features that also send to
//! every peer they have one with.

use std::collections::HashMap;

use anchor_sdk::{PeerId, Session, SessionGen};

pub(crate) async fn ensure_capability_open(
    peer: PeerId,
    session_gen: SessionGen,
    session: &Session,
    capability_name: &str,
    capability_major: u32,
    cache: &mut HashMap<(PeerId, SessionGen), u64>,
) -> Result<u64, String> {
    let id = session
        .open_capability(capability_name, capability_major)
        .await
        .map_err(|e| e.to_string())?;
    cache.insert((peer, session_gen), id);
    Ok(id)
}
