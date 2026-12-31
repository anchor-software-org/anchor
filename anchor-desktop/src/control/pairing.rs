use std::sync::{Arc, Mutex};

use anchor_core::AnchorCore;
use anchor_sdk::{IncomingPairingInfo, PeerEvent};
use serde_json::json;
use tokio::{runtime::Handle, sync::broadcast::error::RecvError};

use super::{handler::Reply, request::PairAction};

/// Devices waiting to be paired, for when there is no window to ask in.
#[derive(Clone, Default)]
pub struct WaitingDevices(Arc<Mutex<Vec<IncomingPairingInfo>>>);

impl WaitingDevices {
    pub fn follow(core: &AnchorCore, rt: &Handle) -> Self {
        let waiting = Self::default();
        let mut events = core.peers.subscribe();
        let all = waiting.clone();
        rt.spawn(async move {
            loop {
                match events.recv().await {
                    Ok(PeerEvent::PairingRequested(info)) => all.add(info),
                    Ok(PeerEvent::PairingWithdrawn { pairing_id }) => {
                        all.0.lock().unwrap().retain(|w| w.pairing_id != pairing_id);
                    }
                    Err(RecvError::Closed) => break,
                    _ => {}
                }
            }
        });
        waiting
    }

    /// A device that asks again replaces its earlier request.
    fn add(&self, info: IncomingPairingInfo) {
        let mut waiting = self.0.lock().unwrap();
        waiting.retain(|w| w.peer_id != info.peer_id);
        waiting.push(info);
    }

    /// Takes the device called `name`, or the only one waiting.
    fn take(&self, name: Option<&str>) -> Result<IncomingPairingInfo, String> {
        let mut waiting = self.0.lock().unwrap();
        let matches: Vec<usize> = (0..waiting.len())
            .filter(|&i| {
                let info = &waiting[i];
                name.is_none_or(|n| info.display_name.eq_ignore_ascii_case(n) || info.number == n)
            })
            .collect();
        match (matches.as_slice(), name) {
            ([one], _) => Ok(waiting.remove(*one)),
            ([], Some(name)) => Err(format!("No device called \"{name}\" is waiting to be paired")),
            ([], None) => Err("No device is waiting to be paired".into()),
            _ => Err(format!("Several devices are waiting. Choose one by its number:\n{}", list(&waiting))),
        }
    }

    pub(super) async fn handle(&self, core: &AnchorCore, action: Option<PairAction>) -> Result<Reply, String> {
        let (device, accept) = match action {
            None => {
                let waiting = self.0.lock().unwrap();
                return Ok(Reply {
                    text: if waiting.is_empty() {
                        "No device is waiting to be paired".into()
                    } else {
                        list(&waiting)
                    },
                    data: waiting
                        .iter()
                        .map(|w| json!({ "name": w.display_name, "number": w.number }))
                        .collect(),
                    then: None,
                });
            }
            Some(PairAction::Approve { device }) => (device, true),
            Some(PairAction::Reject { device }) => (device, false),
        };
        let info = self.take(device.as_deref())?;
        core.peers
            .respond_to_pairing(info.pairing_id, accept)
            .await
            .map_err(|e| format!("{} is no longer waiting: {e}", info.display_name))?;
        let done = if accept { "Paired with" } else { "Rejected" };
        Ok(Reply {
            text: format!("{done} {}", info.display_name),
            data: json!({ "name": info.display_name, "paired": accept }),
            then: None,
        })
    }
}

fn list(waiting: &[IncomingPairingInfo]) -> String {
    let lines: Vec<String> = waiting.iter().map(|w| format!("{}  {}", w.number, w.display_name)).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use anchor_sdk::PeerId;

    use super::*;

    fn request(pairing_id: u64, peer: u8, name: &str) -> IncomingPairingInfo {
        IncomingPairingInfo {
            pairing_id,
            peer_id: PeerId([peer; 32]),
            display_name: name.into(),
            device_kind: 0,
            certificate_fingerprint: [peer; 32],
            number: format!("{peer:06}"),
            transcript_hash: [0; 32],
            remote_addr: None,
        }
    }

    #[test]
    fn the_right_device_is_answered() {
        let waiting = WaitingDevices::default();
        let take = |name| waiting.take(name).map(|w| w.pairing_id);
        assert!(take(None).is_err());

        waiting.add(request(1, 1, "Phone"));
        waiting.add(request(2, 1, "Phone"));
        assert_eq!(take(None), Ok(2), "asking again replaces the first request");
        assert!(take(None).is_err(), "a request is answered once");

        // Two devices can have the same name, so never guess between them.
        waiting.add(request(3, 1, "Phone"));
        waiting.add(request(4, 2, "Phone"));
        assert!(take(None).unwrap_err().contains("000002  Phone"));
        assert!(take(Some("phone")).is_err());
        assert!(take(Some("Tablet")).is_err());
        assert_eq!(take(Some("000002")), Ok(4));
        assert_eq!(take(Some("phone")), Ok(3));
    }
}
