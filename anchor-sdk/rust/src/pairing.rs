use sha2::{Digest, Sha256};

use crate::{NODE_ID_BYTES, ProtocolViolation, SHA256_BYTES, v2};

/// The number both devices show while pairing, so the user can see that each has
/// the other's certificate. Every SDK must work it out the same way.
pub fn number(asking: &[u8; SHA256_BYTES], asked: &[u8; SHA256_BYTES]) -> String {
    let digest = Sha256::new()
        .chain_update(b"anchor/pairing-number/v1")
        .chain_update(asking)
        .chain_update(asked)
        .finalize();
    let start = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    format!("{:06}", start % 1_000_000)
}

/// A peer that completed user-approved pairing and whose certificate is pinned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairedPeer {
    pub node_id: [u8; NODE_ID_BYTES],
    pub certificate_fingerprint: [u8; SHA256_BYTES],
    pub display_name: String,
    pub device_kind: i32,
}

/// Host-owned persistence boundary. Desktop, Android, and iOS each adapt this
/// to their own secure store; the SDK never chooses a database or keychain.
pub trait PairedPeerStore {
    type Error;

    fn save(&mut self, peer: &PairedPeer) -> Result<(), Self::Error>;
}

/// A validated pairing hello from the initiating peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub node_id: [u8; NODE_ID_BYTES],
    pub display_name: String,
    pub device_kind: i32,
    pub transcript_hash: [u8; SHA256_BYTES],
    pub invitation_id: Vec<u8>,
}

impl Hello {
    pub(crate) fn from_wire(hello: &v2::PairingHello) -> Result<Self, ProtocolViolation> {
        let node_id = hello
            .node_id
            .as_ref()
            .ok_or(ProtocolViolation::InvalidLength {
                field: "node_id",
                expected: NODE_ID_BYTES,
                actual: 0,
            })?;
        let display = hello
            .display
            .as_ref()
            .ok_or(ProtocolViolation::InvalidLength {
                field: "display",
                expected: 1,
                actual: 0,
            })?;
        let node_id_bytes: [u8; NODE_ID_BYTES] =
            node_id
                .value
                .as_slice()
                .try_into()
                .map_err(|_| ProtocolViolation::InvalidLength {
                    field: "node_id",
                    expected: NODE_ID_BYTES,
                    actual: node_id.value.len(),
                })?;
        let transcript_hash: [u8; SHA256_BYTES] =
            hello.transcript_hash.as_slice().try_into().map_err(|_| {
                ProtocolViolation::InvalidLength {
                    field: "transcript_hash",
                    expected: SHA256_BYTES,
                    actual: hello.transcript_hash.len(),
                }
            })?;
        Ok(Self {
            node_id: node_id_bytes,
            display_name: display.display_name.clone(),
            device_kind: display.device_kind,
            transcript_hash,
            invitation_id: hello.invitation_id.clone(),
        })
    }

    pub(crate) fn to_wire(&self) -> v2::PairingHello {
        v2::PairingHello {
            invitation_id: self.invitation_id.clone(),
            node_id: Some(v2::NodeId {
                value: self.node_id.to_vec(),
            }),
            display: Some(v2::PeerDisplayInfo {
                display_name: self.display_name.clone(),
                device_kind: self.device_kind,
            }),
            transcript_hash: self.transcript_hash.to_vec(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingRequest {
    pub node_id: [u8; NODE_ID_BYTES],
    pub certificate_fingerprint: [u8; SHA256_BYTES],
    pub display_name: String,
    pub device_kind: i32,
    pub transcript_hash: [u8; SHA256_BYTES],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PairingState {
    #[default]
    Idle,
    AwaitingUser(PairingRequest),
    Paired(PairedPeer),
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingStateError {
    NotAwaitingUser,
    InvalidHello(ProtocolViolation),
    StoreFailed,
}

/// State owned by one host pairing flow. Has no sockets and never persists a
/// peer until `approve` succeeds.
#[derive(Debug, Default)]
pub struct PairingController {
    state: PairingState,
}

impl PairingController {
    pub fn state(&self) -> &PairingState {
        &self.state
    }

    pub fn receive_hello(
        &mut self,
        hello: &v2::PairingHello,
        transport_certificate_fingerprint: [u8; SHA256_BYTES],
    ) -> Result<&PairingRequest, PairingStateError> {
        let validated = Hello::from_wire(hello).map_err(PairingStateError::InvalidHello)?;
        self.state = PairingState::AwaitingUser(PairingRequest {
            node_id: validated.node_id,
            certificate_fingerprint: transport_certificate_fingerprint,
            display_name: validated.display_name,
            device_kind: validated.device_kind,
            transcript_hash: validated.transcript_hash,
        });
        match &self.state {
            PairingState::AwaitingUser(request) => Ok(request),
            _ => unreachable!(),
        }
    }

    pub fn approve<S: PairedPeerStore>(
        &mut self,
        store: &mut S,
    ) -> Result<v2::PairingApprove, PairingStateError> {
        let request = match &self.state {
            PairingState::AwaitingUser(request) => request.clone(),
            _ => return Err(PairingStateError::NotAwaitingUser),
        };
        let paired = PairedPeer {
            node_id: request.node_id,
            certificate_fingerprint: request.certificate_fingerprint,
            display_name: request.display_name,
            device_kind: request.device_kind,
        };
        store
            .save(&paired)
            .map_err(|_| PairingStateError::StoreFailed)?;
        self.state = PairingState::Paired(paired);
        Ok(v2::PairingApprove {
            transcript_hash: request.transcript_hash.to_vec(),
            approver_certificate_der: Vec::new(),
        })
    }

    pub fn reject(&mut self) -> Result<v2::PairingReject, PairingStateError> {
        if !matches!(self.state, PairingState::AwaitingUser(_)) {
            return Err(PairingStateError::NotAwaitingUser);
        }
        self.state = PairingState::Rejected;
        Ok(v2::PairingReject {})
    }
}

#[cfg(test)]
mod tests {
    use super::number;

    #[test]
    fn number_is_the_same_in_every_sdk() {
        let examples = include_str!("../../protocol/pairing-numbers.txt");
        let mut checked = 0;
        for line in examples.lines().filter(|line| !line.starts_with('#')) {
            let [asking, asked, expected] = line.split(' ').collect::<Vec<_>>()[..] else {
                panic!("bad line: {line}");
            };
            let fingerprint = |text: &str| hex::decode(text).unwrap().try_into().unwrap();
            assert_eq!(number(&fingerprint(asking), &fingerprint(asked)), expected);
            checked += 1;
        }
        assert!(checked > 0);
    }
}
