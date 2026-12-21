//! Canonical helpers for the `org.anchor.clipboard@1` capability.
//!
//! Clipboard providers exchange serialized `ClipboardPublish` and
//! `ClipboardClear` messages through the negotiated capability record path.
//! Keeping the type URL and protobuf construction here prevents each host
//! application from inventing a subtly different payload contract.

use prost::Message;

use crate::{NODE_ID_BYTES, v2};

pub const ENDPOINT_ID: &str = "io.anchor.desktop";
pub const CAPABILITY_NAME: &str = "org.anchor.clipboard";
pub const CAPABILITY_MAJOR: u32 = 1;
pub const PUBLISH_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.clipboard.ClipboardPublish";
pub const CLEAR_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.clipboard.ClipboardClear";

/// Maximum PNG payload size accepted for `org.anchor.clipboard@1` records,
/// leaving generous headroom beneath the 1 MiB SDK control-record ceiling.
pub const INLINE_PNG_BYTES: usize = 900 * 1024;
pub const MAX_PNG_BYTES: usize = 64 * 1024 * 1024;
pub const PNG_STREAM_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.clipboard.ClipboardPngStream";

pub fn png_header(revision: u64, size: u32, digest: [u8; 32]) -> [u8; 44] {
    let mut header = [0; 44];
    header[..8].copy_from_slice(&revision.to_be_bytes());
    header[8..12].copy_from_slice(&size.to_be_bytes());
    header[12..].copy_from_slice(&digest);
    header
}

pub fn parse_png_header(header: &[u8; 44]) -> Option<(u64, usize, [u8; 32])> {
    let size = u32::from_be_bytes(header[8..12].try_into().ok()?) as usize;
    (INLINE_PNG_BYTES < size && size <= MAX_PNG_BYTES).then_some((
        u64::from_be_bytes(header[..8].try_into().ok()?),
        size,
        header[12..].try_into().ok()?,
    ))
}

/// Canonical 8-byte PNG signature (`\x89PNG\r\n\x1a\n`).
pub const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PngValidationError {
    #[error("payload does not start with PNG magic bytes")]
    InvalidMagic,
    #[error("PNG payload too large ({size} bytes, max {max} bytes)")]
    PayloadTooLarge { size: usize, max: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardContent {
    Text(String),
    Png(Vec<u8>),
}

/// Validate that `bytes` starts with the PNG signature and fits within `MAX_PNG_BYTES`.
pub fn validate_png(bytes: &[u8]) -> Result<(), PngValidationError> {
    if bytes.len() > MAX_PNG_BYTES {
        return Err(PngValidationError::PayloadTooLarge {
            size: bytes.len(),
            max: MAX_PNG_BYTES,
        });
    }
    if bytes.len() < PNG_MAGIC.len() || !bytes.starts_with(&PNG_MAGIC) {
        return Err(PngValidationError::InvalidMagic);
    }
    Ok(())
}

/// Convenience predicate for `validate_png(bytes).is_ok()`.
pub fn is_valid_png(bytes: &[u8]) -> bool {
    validate_png(bytes).is_ok()
}

pub fn advertisement() -> v2::CapabilityAdvertisement {
    v2::CapabilityAdvertisement {
        name: CAPABILITY_NAME.into(),
        major: CAPABILITY_MAJOR,
        record_type_urls: vec![
            PUBLISH_TYPE_URL.into(),
            CLEAR_TYPE_URL.into(),
            PNG_STREAM_TYPE_URL.into(),
        ],
        supports_datagrams: false,
    }
}

pub fn endpoint_advertisement() -> v2::EndpointAdvertisement {
    v2::EndpointAdvertisement {
        endpoint_id: ENDPOINT_ID.into(),
        capabilities: vec![advertisement()],
    }
}

pub type ClipboardPublish = v2::capabilities::clipboard::ClipboardPublish;
pub type ClipboardClear = v2::capabilities::clipboard::ClipboardClear;

pub fn encode_text(
    origin_node_id: [u8; NODE_ID_BYTES],
    revision: u64,
    text: impl Into<String>,
) -> Vec<u8> {
    ClipboardPublish {
        origin_node_id: Some(v2::NodeId {
            value: origin_node_id.to_vec(),
        }),
        revision,
        content: Some(
            v2::capabilities::clipboard::clipboard_publish::Content::TextUtf8(text.into()),
        ),
    }
    .encode_to_vec()
}

pub fn encode_png(
    origin_node_id: [u8; NODE_ID_BYTES],
    revision: u64,
    png: impl Into<Vec<u8>>,
) -> Vec<u8> {
    ClipboardPublish {
        origin_node_id: Some(v2::NodeId {
            value: origin_node_id.to_vec(),
        }),
        revision,
        content: Some(v2::capabilities::clipboard::clipboard_publish::Content::Png(png.into())),
    }
    .encode_to_vec()
}

/// Validate an inline PNG and encode a `ClipboardPublish` record.
pub fn encode_publish_png(
    origin_node_id: [u8; NODE_ID_BYTES],
    revision: u64,
    png: impl Into<Vec<u8>>,
) -> Result<Vec<u8>, PngValidationError> {
    let png = png.into();
    validate_png(&png)?;
    if png.len() > INLINE_PNG_BYTES {
        return Err(PngValidationError::PayloadTooLarge {
            size: png.len(),
            max: INLINE_PNG_BYTES,
        });
    }
    Ok(encode_png(origin_node_id, revision, png))
}

pub fn decode_publish(bytes: &[u8]) -> Result<ClipboardPublish, prost::DecodeError> {
    ClipboardPublish::decode(bytes)
}

pub fn decode_content(publish: ClipboardPublish) -> Option<ClipboardContent> {
    match publish.content? {
        v2::capabilities::clipboard::clipboard_publish::Content::TextUtf8(text) => {
            Some(ClipboardContent::Text(text))
        }
        v2::capabilities::clipboard::clipboard_publish::Content::Png(png) => {
            Some(ClipboardContent::Png(png))
        }
    }
}

pub fn decode_publish_content(
    bytes: &[u8],
) -> Result<Option<ClipboardContent>, prost::DecodeError> {
    Ok(decode_content(decode_publish(bytes)?))
}

pub fn encode_clear(origin_node_id: [u8; NODE_ID_BYTES], revision: u64) -> Vec<u8> {
    ClipboardClear {
        origin_node_id: Some(v2::NodeId {
            value: origin_node_id.to_vec(),
        }),
        revision,
    }
    .encode_to_vec()
}

pub fn decode_clear(bytes: &[u8]) -> Result<ClipboardClear, prost::DecodeError> {
    ClipboardClear::decode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trip_uses_canonical_type() {
        let bytes = encode_text([7; NODE_ID_BYTES], 4, "hello");
        let message = decode_publish(&bytes).unwrap();
        assert_eq!(message.revision, 4);
        assert_eq!(
            message.origin_node_id.unwrap().value,
            vec![7; NODE_ID_BYTES]
        );
        assert!(matches!(
            message.content,
            Some(v2::capabilities::clipboard::clipboard_publish::Content::TextUtf8(text))
                if text == "hello"
        ));
    }

    #[test]
    fn stream_header_matches_android_and_enforces_bounds() {
        let header = png_header(9, 1 << 20, [7; 32]);
        assert_eq!(&header[..12], &[0, 0, 0, 0, 0, 0, 0, 9, 0, 16, 0, 0]);
        assert_eq!(parse_png_header(&header), Some((9, 1 << 20, [7; 32])));
        for (size, valid) in [
            (INLINE_PNG_BYTES, false),
            (INLINE_PNG_BYTES + 1, true),
            (MAX_PNG_BYTES, true),
            (MAX_PNG_BYTES + 1, false),
        ] {
            let header = png_header(1, size as u32, [0; 32]);
            assert_eq!(parse_png_header(&header).is_some(), valid);
        }
    }

    #[test]
    fn clear_round_trip_preserves_revision() {
        let bytes = encode_clear([9; NODE_ID_BYTES], 8);
        let message = decode_clear(&bytes).unwrap();
        assert_eq!(message.revision, 8);
        assert_eq!(
            message.origin_node_id.unwrap().value,
            vec![9; NODE_ID_BYTES]
        );
    }

    #[test]
    fn png_round_trip_uses_canonical_type() {
        let mut png = PNG_MAGIC.to_vec();
        png.extend_from_slice(&[0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R']);
        let bytes = encode_publish_png([5; NODE_ID_BYTES], 12, png.clone()).unwrap();
        let message = decode_publish(&bytes).unwrap();
        assert_eq!(message.revision, 12);
        assert_eq!(
            message.origin_node_id.as_ref().unwrap().value,
            vec![5; NODE_ID_BYTES]
        );
        assert_eq!(decode_content(message), Some(ClipboardContent::Png(png.clone())));
        assert_eq!(
            decode_publish_content(&bytes).unwrap(),
            Some(ClipboardContent::Png(png))
        );
    }

    #[test]
    fn decode_content_handles_text() {
        let bytes = encode_text([3; NODE_ID_BYTES], 2, "abc");
        assert_eq!(
            decode_publish_content(&bytes).unwrap(),
            Some(ClipboardContent::Text("abc".into()))
        );
    }

    #[test]
    fn encode_publish_png_rejects_invalid_magic_and_oversized() {
        assert_eq!(
            encode_publish_png([1; NODE_ID_BYTES], 1, b"not a png".to_vec()),
            Err(PngValidationError::InvalidMagic)
        );
        assert_eq!(
            encode_publish_png([1; NODE_ID_BYTES], 1, Vec::new()),
            Err(PngValidationError::InvalidMagic)
        );

        let mut oversized = PNG_MAGIC.to_vec();
        oversized.resize(MAX_PNG_BYTES + 1, 0);
        assert_eq!(
            encode_publish_png([1; NODE_ID_BYTES], 1, oversized),
            Err(PngValidationError::PayloadTooLarge {
                size: MAX_PNG_BYTES + 1,
                max: MAX_PNG_BYTES,
            })
        );
    }
}
