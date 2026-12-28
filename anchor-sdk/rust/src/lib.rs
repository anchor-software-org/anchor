//! Native Rust SDK foundation for Anchor Protocol v2 (`anchor/2`).
//!
//! Owns protocol validation, wire framing (`ANCR 2.0` control stream and
//! in-band `StreamHeader` data streams), symmetric QUIC endpoint (`AnchorEndpoint`),
//! and authenticated `Session` / `PairingSession` lifecycles.

use prost::Message;
use sha2::Digest;
use thiserror::Error;

pub mod additional;
pub mod audio;
pub mod calls;
pub mod camera;
pub mod clipboard;
pub mod commands;
pub mod crypto;
pub mod device;
pub mod endpoint;
pub mod files;
pub mod input;
mod link;
pub mod media;
pub mod notifications;
pub mod pairing;
pub mod peer_manager;
pub mod quinn_transport;
pub mod screen;
pub mod session;
pub mod sms;
pub mod ui;
pub mod video_frame;

pub use endpoint::{
    AnchorEndpoint, EndpointConfig, EndpointError, EndpointIdentity, IncomingConnection,
};
pub use peer_manager::{
    DialDirection, IncomingPairingInfo, InstallDecision, LinkKind, LinkPreference, PeerAddress,
    PeerConnectionState, PeerEndpoint, PeerError, PeerEvent, PeerId, PeerSnapshot, PeerTable,
    PeersHandle, SessionGen, TrustState, TrustedPeer,
};
pub use session::{
    AcceptedSession, AcceptedStream, ControlRecordBuffer, DatagramSendError,
    DatagramTransportStats, PairingOutcome, PairingSession, ReliableRecvStream, ReliableSendStream,
    ReliableStream, Session, SessionError, SessionEvent, SessionIdentity, SessionPeer,
    encode_control_record_into,
};

pub mod wire {
    include!(concat!(env!("OUT_DIR"), "/wire.rs"));
}

/// Generated Protocol v2 message types.
pub use wire::anchor::v2;

pub const ALPN: &[u8] = b"anchor/2";
pub const CONTROL_MAGIC: [u8; 4] = *b"ANCR";
pub const PROTOCOL_MAJOR: u8 = 2;
pub const PROTOCOL_MINOR: u8 = 0;
pub const SDK_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const NODE_ID_BYTES: usize = 32;
pub const INVITATION_ID_BYTES: usize = 16;
pub const SHA256_BYTES: usize = 32;
pub const MAX_CONTROL_RECORD_BYTES: usize = 1024 * 1024;
pub const MAX_STREAM_HEADER_BYTES: usize = 4096;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ProtocolViolation {
    #[error("unsupported protocol major {0}")]
    UnsupportedMajor(u32),
    #[error("unsupported protocol minor {0}: ahead of this build's supported minor")]
    UnsupportedMinor(u32),
    #[error("pairing invitation has an invalid {field} length: expected {expected}, got {actual}")]
    InvalidLength {
        field: &'static str,
        expected: usize,
        actual: usize,
    },
    #[error("pairing invitation endpoint is empty")]
    EmptyEndpoint,
    #[error("pairing invitation has expired")]
    InvitationExpired,
    #[error("pairing invitation certificate does not match its advertised fingerprint")]
    CertificateFingerprintMismatch,
    #[error("control envelope cannot set request_id and response_to together")]
    AmbiguousCorrelation,
    #[error("control envelope has no body")]
    MissingBody,
    #[error("control stream is missing the ANCR preface")]
    InvalidControlMagic,
    #[error("unsupported control-stream version {major}.{minor}")]
    UnsupportedControlVersion { major: u8, minor: u8 },
    #[error("control record exceeds the {MAX_CONTROL_RECORD_BYTES}-byte limit")]
    ControlRecordTooLarge,
    #[error("control stream ended before a complete record was available")]
    TruncatedControlRecord,
    #[error("control record protobuf is malformed")]
    MalformedControlRecord,
    #[error("stream header exceeds the {MAX_STREAM_HEADER_BYTES}-byte limit")]
    StreamHeaderTooLarge,
    #[error("stream header is truncated")]
    TruncatedStreamHeader,
    #[error("stream header is malformed or missing required fields")]
    MalformedStreamHeader,
}

/// Validates a QR/manual invitation before a QUIC connection is attempted.
pub fn validate_pairing_invitation(
    invitation: &v2::PairingInvitation,
    now_unix_ms: u64,
) -> Result<(), ProtocolViolation> {
    let version = invitation
        .protocol_version
        .as_ref()
        .ok_or(ProtocolViolation::UnsupportedMajor(0))?;
    if version.major != u32::from(PROTOCOL_MAJOR) {
        return Err(ProtocolViolation::UnsupportedMajor(version.major));
    }
    if version.minor > u32::from(PROTOCOL_MINOR) {
        return Err(ProtocolViolation::UnsupportedMinor(version.minor));
    }
    validate_length(
        "invitation_id",
        &invitation.invitation_id,
        INVITATION_ID_BYTES,
    )?;
    if invitation.endpoint.trim().is_empty() {
        return Err(ProtocolViolation::EmptyEndpoint);
    }
    let node_id = invitation
        .inviter_node_id
        .as_ref()
        .ok_or(ProtocolViolation::InvalidLength {
            field: "inviter_node_id",
            expected: NODE_ID_BYTES,
            actual: 0,
        })?;
    validate_length("inviter_node_id", &node_id.value, NODE_ID_BYTES)?;
    validate_length(
        "inviter_certificate_fingerprint",
        &invitation.inviter_certificate_fingerprint,
        SHA256_BYTES,
    )?;
    if invitation.inviter_certificate_der.is_empty()
        || invitation.inviter_certificate_der.len() > 4096
    {
        return Err(ProtocolViolation::InvalidLength {
            field: "inviter_certificate_der",
            expected: 4096,
            actual: invitation.inviter_certificate_der.len(),
        });
    }
    let actual_fingerprint = sha2::Sha256::digest(&invitation.inviter_certificate_der);
    if actual_fingerprint.as_slice() != invitation.inviter_certificate_fingerprint {
        return Err(ProtocolViolation::CertificateFingerprintMismatch);
    }
    validate_length("pairing_nonce", &invitation.pairing_nonce, SHA256_BYTES)?;
    if invitation.expires_at_unix_ms <= now_unix_ms {
        return Err(ProtocolViolation::InvitationExpired);
    }
    Ok(())
}

/// Applies common invariants before phase and capability-specific dispatch.
pub fn validate_control_envelope(envelope: &v2::ControlEnvelope) -> Result<(), ProtocolViolation> {
    if envelope.request_id != 0 && envelope.response_to != 0 {
        return Err(ProtocolViolation::AmbiguousCorrelation);
    }
    if envelope.body.is_none() {
        return Err(ProtocolViolation::MissingBody);
    }
    Ok(())
}

/// Encodes the v2 stream preface (`ANCR\x02\x00`) and one length-delimited
/// `ControlEnvelope`.
pub fn encode_first_control_record(
    envelope: &v2::ControlEnvelope,
) -> Result<Vec<u8>, ProtocolViolation> {
    validate_control_envelope(envelope)?;
    let payload_len = envelope.encoded_len();
    if payload_len > MAX_CONTROL_RECORD_BYTES {
        return Err(ProtocolViolation::ControlRecordTooLarge);
    }
    let mut frame = Vec::with_capacity(CONTROL_MAGIC.len() + 2 + 10 + payload_len);
    frame.extend_from_slice(&CONTROL_MAGIC);
    frame.push(PROTOCOL_MAJOR);
    frame.push(PROTOCOL_MINOR);
    envelope
        .encode_length_delimited(&mut frame)
        .map_err(|_| ProtocolViolation::MalformedControlRecord)?;
    Ok(frame)
}

/// Decodes the first control-stream record (`ANCR\x02\x00` + varint + envelope).
pub fn decode_first_control_record(
    input: &[u8],
) -> Result<(v2::ControlEnvelope, usize), ProtocolViolation> {
    if input.len() < CONTROL_MAGIC.len() + 2 {
        return Err(ProtocolViolation::TruncatedControlRecord);
    }
    if input[..CONTROL_MAGIC.len()] != CONTROL_MAGIC {
        return Err(ProtocolViolation::InvalidControlMagic);
    }
    let major = input[CONTROL_MAGIC.len()];
    let minor = input[CONTROL_MAGIC.len() + 1];
    if major != PROTOCOL_MAJOR || minor > PROTOCOL_MINOR {
        return Err(ProtocolViolation::UnsupportedControlVersion { major, minor });
    }
    let (length, length_bytes) = decode_varint(&input[CONTROL_MAGIC.len() + 2..])?;
    let length = usize::try_from(length).map_err(|_| ProtocolViolation::ControlRecordTooLarge)?;
    if length > MAX_CONTROL_RECORD_BYTES {
        return Err(ProtocolViolation::ControlRecordTooLarge);
    }
    let payload_start = CONTROL_MAGIC.len() + 2 + length_bytes;
    let payload_end = payload_start
        .checked_add(length)
        .ok_or(ProtocolViolation::ControlRecordTooLarge)?;
    let payload = input
        .get(payload_start..payload_end)
        .ok_or(ProtocolViolation::TruncatedControlRecord)?;
    let envelope = v2::ControlEnvelope::decode(payload)
        .map_err(|_| ProtocolViolation::MalformedControlRecord)?;
    validate_control_envelope(&envelope)?;
    Ok((envelope, payload_end))
}

/// Encodes an in-band `StreamHeader` (`varint length + protobuf`) written as
/// the opening bytes of every data QUIC bidirectional stream.
pub fn encode_stream_header(header: &v2::StreamHeader) -> Result<Vec<u8>, ProtocolViolation> {
    validate_stream_header(header)?;
    let len = header.encoded_len();
    if len > MAX_STREAM_HEADER_BYTES {
        return Err(ProtocolViolation::StreamHeaderTooLarge);
    }
    let mut out = Vec::with_capacity(5 + len);
    header
        .encode_length_delimited(&mut out)
        .map_err(|_| ProtocolViolation::MalformedStreamHeader)?;
    Ok(out)
}

/// Decodes an in-band `StreamHeader` and returns `(header, bytes_consumed)`.
pub fn decode_stream_header(input: &[u8]) -> Result<(v2::StreamHeader, usize), ProtocolViolation> {
    let (length, length_bytes) = decode_varint(input).map_err(|err| match err {
        ProtocolViolation::TruncatedControlRecord => ProtocolViolation::TruncatedStreamHeader,
        _ => ProtocolViolation::StreamHeaderTooLarge,
    })?;
    let length = usize::try_from(length).map_err(|_| ProtocolViolation::StreamHeaderTooLarge)?;
    if length > MAX_STREAM_HEADER_BYTES {
        return Err(ProtocolViolation::StreamHeaderTooLarge);
    }
    let end = length_bytes
        .checked_add(length)
        .ok_or(ProtocolViolation::StreamHeaderTooLarge)?;
    let payload = input
        .get(length_bytes..end)
        .ok_or(ProtocolViolation::TruncatedStreamHeader)?;
    let header = v2::StreamHeader::decode(payload)
        .map_err(|_| ProtocolViolation::MalformedStreamHeader)?;
    validate_stream_header(&header)?;
    Ok((header, end))
}

fn validate_stream_header(header: &v2::StreamHeader) -> Result<(), ProtocolViolation> {
    if header.capability_session_id == 0 || header.payload_type_url.trim().is_empty() {
        return Err(ProtocolViolation::MalformedStreamHeader);
    }
    Ok(())
}

fn validate_length(
    field: &'static str,
    value: &[u8],
    expected: usize,
) -> Result<(), ProtocolViolation> {
    if value.len() == expected {
        Ok(())
    } else {
        Err(ProtocolViolation::InvalidLength {
            field,
            expected,
            actual: value.len(),
        })
    }
}

fn decode_varint(input: &[u8]) -> Result<(u64, usize), ProtocolViolation> {
    let mut value = 0_u64;
    for (index, byte) in input.iter().copied().enumerate() {
        if index == 10 || (index == 9 && byte > 1) {
            return Err(ProtocolViolation::ControlRecordTooLarge);
        }
        value |= u64::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            return Ok((value, index + 1));
        }
    }
    Err(ProtocolViolation::TruncatedControlRecord)
}

#[cfg(test)]
mod tests {
    use super::*;
    use v2::control_envelope::Body;

    #[test]
    fn v2_conformance_fixtures_decode_as_complete_records() {
        for fixture in [
            include_str!("../../protocol/fixtures/v2/control/pairing-reject.hex"),
            include_str!("../../protocol/fixtures/v2/control/capability-open.hex"),
            include_str!("../../protocol/fixtures/v2/control/capability-opened.hex"),
            include_str!("../../protocol/fixtures/v2/control/datagram-flow-open.hex"),
            include_str!("../../protocol/fixtures/v2/control/datagram-flow-opened.hex"),
            include_str!("../../protocol/fixtures/v2/control/ping.hex"),
            include_str!("../../protocol/fixtures/v2/control/pong.hex"),
            include_str!("../../protocol/fixtures/v2/control/session-close.hex"),
        ] {
            let bytes = hex::decode(fixture.trim()).unwrap();
            let (_, consumed) = decode_first_control_record(&bytes).unwrap();
            assert_eq!(consumed, bytes.len());
        }

        let sh_bytes =
            hex::decode(include_str!("../../protocol/fixtures/v2/stream/stream-header.hex").trim())
                .unwrap();
        let (header, consumed) = decode_stream_header(&sh_bytes).unwrap();
        assert_eq!(consumed, sh_bytes.len());
        assert_eq!(header.capability_session_id, 1);
        assert_eq!(
            header.payload_type_url,
            "type.googleapis.com/anchor.v2.capabilities.files.FileOffer"
        );
    }

    #[test]
    fn v2_control_preface_and_pairing_reject_round_trip() {
        let envelope = v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(Body::PairingReject(v2::PairingReject {})),
        };
        let encoded = encode_first_control_record(&envelope).unwrap();
        assert_eq!(hex::encode(&encoded), "414e43520200026200");
        let (decoded, consumed) = decode_first_control_record(&encoded).unwrap();
        assert_eq!(decoded, envelope);
        assert_eq!(consumed, encoded.len());
    }

    #[test]
    fn stream_header_round_trips_and_rejects_empty_fields() {
        let header = v2::StreamHeader {
            capability_session_id: 3,
            payload_type_url: "type.googleapis.com/anchor.v2.capabilities.files.FileChunk".into(),
        };
        let encoded = encode_stream_header(&header).unwrap();
        let (decoded, consumed) = decode_stream_header(&encoded).unwrap();
        assert_eq!(decoded, header);
        assert_eq!(consumed, encoded.len());

        assert_eq!(
            encode_stream_header(&v2::StreamHeader {
                capability_session_id: 0,
                payload_type_url: "type.googleapis.com/x".into(),
            }),
            Err(ProtocolViolation::MalformedStreamHeader)
        );
        assert_eq!(
            encode_stream_header(&v2::StreamHeader {
                capability_session_id: 1,
                payload_type_url: "   ".into(),
            }),
            Err(ProtocolViolation::MalformedStreamHeader)
        );
    }

    #[test]
    fn v2_rejects_v1_control_preface_and_future_minor() {
        let envelope = v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(Body::PairingReject(v2::PairingReject {})),
        };
        let mut frame = encode_first_control_record(&envelope).unwrap();
        frame[CONTROL_MAGIC.len()] = 1;
        assert_eq!(
            decode_first_control_record(&frame),
            Err(ProtocolViolation::UnsupportedControlVersion { major: 1, minor: 0 })
        );
        frame[CONTROL_MAGIC.len()] = 2;
        frame[CONTROL_MAGIC.len() + 1] = 1;
        assert_eq!(
            decode_first_control_record(&frame),
            Err(ProtocolViolation::UnsupportedControlVersion { major: 2, minor: 1 })
        );
    }

    #[test]
    fn invitation_validates_without_legacy_device_id() {
        let cert = vec![5; 128];
        let invitation = v2::PairingInvitation {
            protocol_version: Some(v2::ProtocolVersion { major: 2, minor: 0 }),
            invitation_id: vec![1; INVITATION_ID_BYTES],
            endpoint: "192.0.2.5:5027".into(),
            inviter_node_id: Some(v2::NodeId {
                value: vec![2; NODE_ID_BYTES],
            }),
            inviter_certificate_fingerprint: sha2::Sha256::digest(&cert).to_vec(),
            expires_at_unix_ms: 101,
            pairing_nonce: vec![4; SHA256_BYTES],
            inviter_certificate_der: cert,
        };
        assert_eq!(validate_pairing_invitation(&invitation, 100), Ok(()));
    }

    #[test]
    fn pairing_controller_persists_only_after_approval() {
        struct Store(Option<pairing::PairedPeer>);
        impl pairing::PairedPeerStore for Store {
            type Error = ();
            fn save(&mut self, peer: &pairing::PairedPeer) -> Result<(), Self::Error> {
                self.0 = Some(peer.clone());
                Ok(())
            }
        }

        let mut controller = pairing::PairingController::default();
        let hello = v2::PairingHello {
            invitation_id: vec![],
            node_id: Some(v2::NodeId {
                value: vec![9; NODE_ID_BYTES],
            }),
            display: Some(v2::PeerDisplayInfo {
                display_name: "Phone".into(),
                device_kind: v2::DeviceKind::Phone as i32,
            }),
            transcript_hash: vec![7; SHA256_BYTES],
        };
        controller.receive_hello(&hello, [4; SHA256_BYTES]).unwrap();
        let mut store = Store(None);
        let approve = controller.approve(&mut store).unwrap();
        assert_eq!(approve.transcript_hash, vec![7; SHA256_BYTES]);
        assert_eq!(store.0.unwrap().certificate_fingerprint, [4; SHA256_BYTES]);
    }
}
