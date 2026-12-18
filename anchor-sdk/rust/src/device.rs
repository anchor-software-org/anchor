//! Wire helpers for the `org.anchor.device@1` capability.

use crate::v2::{self, CapabilityAdvertisement, EndpointAdvertisement};
use prost::Message;

pub const ENDPOINT_ID: &str = "io.anchor.desktop";
pub const CAPABILITY_NAME: &str = "org.anchor.device";
pub const CAPABILITY_MAJOR: u32 = 1;
pub const STATE_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.device.DeviceState";
pub const THEME_CATALOG_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.device.ThemeCatalog";
pub const OPEN_URL_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.device.OpenUrl";
pub const MAX_HANDOFF_URL_BYTES: usize = 4096;

pub fn advertisement() -> CapabilityAdvertisement {
    CapabilityAdvertisement {
        name: CAPABILITY_NAME.into(),
        major: CAPABILITY_MAJOR,
        record_type_urls: vec![
            STATE_TYPE_URL.into(),
            THEME_CATALOG_TYPE_URL.into(),
            OPEN_URL_TYPE_URL.into(),
        ],
        supports_datagrams: false,
    }
}

pub fn endpoint_advertisement() -> EndpointAdvertisement {
    EndpointAdvertisement {
        endpoint_id: ENDPOINT_ID.into(),
        capabilities: vec![advertisement()],
    }
}

pub type DeviceState = v2::capabilities::device::DeviceState;
pub type ThemeEntry = v2::capabilities::device::ThemeEntry;
pub type ThemeCatalog = v2::capabilities::device::ThemeCatalog;
pub type OpenUrl = v2::capabilities::device::OpenUrl;

pub fn encode_state(state: DeviceState) -> Vec<u8> {
    state.encode_to_vec()
}

pub fn decode_state(bytes: &[u8]) -> Result<DeviceState, prost::DecodeError> {
    DeviceState::decode(bytes)
}

pub fn encode_theme_catalog(catalog: ThemeCatalog) -> Vec<u8> {
    catalog.encode_to_vec()
}

pub fn decode_theme_catalog(bytes: &[u8]) -> Result<ThemeCatalog, prost::DecodeError> {
    ThemeCatalog::decode(bytes)
}

/// Strictly validate an Instant URL Handoff target.
///
/// Only `http://` and `https://` URLs with a non-empty host, `<= 4096` UTF-8
/// bytes, no ASCII control characters/newlines, no whitespace, and no shell
/// metacharacters are accepted.
pub fn validate_handoff_url(url: &str) -> Result<String, String> {
    if url.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("URL must not contain ASCII control characters or newlines".into());
    }
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("URL must not be empty".into());
    }
    if trimmed.len() > MAX_HANDOFF_URL_BYTES {
        return Err(format!(
            "URL exceeds maximum length of {MAX_HANDOFF_URL_BYTES} bytes"
        ));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("URL must not contain whitespace".into());
    }
    if trimmed.chars().any(is_disallowed_shell_metachar) {
        return Err("URL contains disallowed shell metacharacters".into());
    }

    let Some((raw_scheme, rest)) = trimmed.split_once("://") else {
        return Err("URL must use http:// or https://".into());
    };
    let scheme = raw_scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!("unsupported URL scheme '{raw_scheme}'"));
    }

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err("URL must include a non-empty host".into());
    }
    if authority.contains('@') {
        return Err("URL authority must not contain userinfo".into());
    }

    validate_authority(authority)?;
    Ok(format!("{scheme}://{rest}"))
}

fn is_disallowed_shell_metachar(c: char) -> bool {
    matches!(
        c,
        '`' | '$' | ';' | '|' | '<' | '>' | '\\' | '"' | '\'' | '{' | '}'
    )
}

fn validate_authority(authority: &str) -> Result<(), String> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6_host, after_close)) = after_open.split_once(']') else {
            return Err("unterminated IPv6 host literal".into());
        };
        if ipv6_host.is_empty()
            || !ipv6_host
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return Err("invalid IPv6 host literal".into());
        }
        if !after_close.is_empty() {
            let Some(port_str) = after_close.strip_prefix(':') else {
                return Err("unexpected characters after IPv6 host literal".into());
            };
            validate_port(port_str)?;
        }
        return Ok(());
    }

    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if host.is_empty() {
        return Err("URL must include a non-empty host".into());
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return Err("URL host has invalid dot placement".into());
    }
    if host.starts_with('-') || host.ends_with('-') {
        return Err("URL host has invalid hyphen placement".into());
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || (!c.is_ascii() && !c.is_control()))
    {
        return Err("URL host contains invalid characters".into());
    }
    if let Some(port_str) = port {
        validate_port(port_str)?;
    }
    Ok(())
}

fn validate_port(port_str: &str) -> Result<(), String> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("URL port must be numeric".into());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "URL port out of range".to_string())?;
    if port == 0 {
        return Err("URL port must be non-zero".into());
    }
    Ok(())
}

pub fn encode_open_url(url: &str) -> Result<Vec<u8>, String> {
    let validated = validate_handoff_url(url)?;
    Ok(OpenUrl { url: validated }.encode_to_vec())
}

pub fn decode_open_url(bytes: &[u8]) -> Result<OpenUrl, prost::DecodeError> {
    OpenUrl::decode(bytes)
}

pub fn decode_validated_open_url(bytes: &[u8]) -> Result<String, String> {
    let msg = OpenUrl::decode(bytes).map_err(|e| format!("invalid OpenUrl protobuf: {e}"))?;
    validate_handoff_url(&msg.url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_catalog_round_trip() {
        let catalog = ThemeCatalog {
            themes: vec![ThemeEntry {
                id: "anchor-nord".into(),
                name: "Anchor Nord".into(),
                json: r#"{"schema_version":1,"id":"anchor-nord"}"#.into(),
            }],
            active_theme_id: "anchor-nord".into(),
        };
        let encoded = encode_theme_catalog(catalog.clone());
        let decoded = decode_theme_catalog(&encoded).expect("decode theme catalog");
        assert_eq!(decoded, catalog);
        assert!(
            advertisement()
                .record_type_urls
                .contains(&THEME_CATALOG_TYPE_URL.to_string())
        );
    }

    #[test]
    fn open_url_round_trip_and_advertisement() {
        let url = "https://example.com/docs/v2?tab=overview&ref=anchor#top";
        let encoded = encode_open_url(url).expect("encode valid url");
        let decoded = decode_validated_open_url(&encoded).expect("decode valid url");
        assert_eq!(decoded, url);
        assert!(
            advertisement()
                .record_type_urls
                .contains(&OPEN_URL_TYPE_URL.to_string())
        );
    }

    #[test]
    fn validate_handoff_url_accepts_valid_http_and_https() {
        assert_eq!(
            validate_handoff_url("https://example.com").unwrap(),
            "https://example.com"
        );
        assert_eq!(
            validate_handoff_url("http://localhost:8080/path?a=1&b=2#frag").unwrap(),
            "http://localhost:8080/path?a=1&b=2#frag"
        );
        assert_eq!(
            validate_handoff_url("HTTPS://Example.COM/Path").unwrap(),
            "https://Example.COM/Path"
        );
        assert_eq!(
            validate_handoff_url("https://[::1]:8443/test").unwrap(),
            "https://[::1]:8443/test"
        );
        assert_eq!(
            validate_handoff_url("  https://en.wikipedia.org/wiki/Rust_(programming_language)  ")
                .unwrap(),
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
    }

    #[test]
    fn validate_handoff_url_rejects_dangerous_schemes_and_injections() {
        let invalid = [
            "",
            "   ",
            "example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<h1>hi</h1>",
            "intent://scan/#Intent;end",
            "tel:+15551234567",
            "mailto:user@example.com",
            "ftp://example.com/file",
            "https://",
            "https:///etc/passwd",
            "https://:8080/path",
            "https://./path",
            "https://../path",
            "https://evil.com@good.com",
            "https://example.com:0/path",
            "https://example.com:99999/path",
            "https://example.com/a\nb",
            "https://example.com/a\rb",
            "https://example.com/a\0b",
            "https://example.com/a b",
            "https://example.com/$(whoami)",
            "https://example.com/`id`",
            "https://example.com/;rm",
            "https://example.com/|cat",
            "https://example.com/<script>",
            "https://example.com/\"quoted\"",
            "https://example.com/'quoted'",
            "https://example.com/\\escaped",
            "https://example.com/{brace}",
        ];
        for case in invalid {
            assert!(
                validate_handoff_url(case).is_err(),
                "expected invalid URL to be rejected: {case:?}"
            );
            assert!(
                encode_open_url(case).is_err(),
                "expected encode_open_url to reject: {case:?}"
            );
        }

        // Max length boundary
        let prefix = "https://example.com/";
        let exact = format!("{prefix}{}", "a".repeat(MAX_HANDOFF_URL_BYTES - prefix.len()));
        assert!(validate_handoff_url(&exact).is_ok());
        let too_long = format!("{exact}a");
        assert!(validate_handoff_url(&too_long).is_err());

        // Receiver-side decode_validated_open_url rejects raw crafted protobuf payloads
        let malicious_raw = OpenUrl {
            url: "file:///etc/passwd".into(),
        }
        .encode_to_vec();
        assert!(decode_validated_open_url(&malicious_raw).is_err());
    }
}
