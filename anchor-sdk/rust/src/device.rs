//! Wire helpers for the `org.anchor.device@1` capability.

use crate::v2::{self, CapabilityAdvertisement, EndpointAdvertisement};
use prost::Message;

pub const ENDPOINT_ID: &str = "io.anchor.desktop";
pub const CAPABILITY_NAME: &str = "org.anchor.device";
pub const CAPABILITY_MAJOR: u32 = 1;
pub const STATE_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.device.DeviceState";
pub const THEME_CATALOG_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.device.ThemeCatalog";
pub const RING_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.device.DeviceRing";

pub fn advertisement() -> CapabilityAdvertisement {
    CapabilityAdvertisement {
        name: CAPABILITY_NAME.into(),
        major: CAPABILITY_MAJOR,
        record_type_urls: vec![
            STATE_TYPE_URL.into(),
            THEME_CATALOG_TYPE_URL.into(),
            RING_TYPE_URL.into(),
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
pub type DeviceRing = v2::capabilities::device::DeviceRing;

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

pub fn encode_ring(ring: DeviceRing) -> Vec<u8> {
    ring.encode_to_vec()
}

pub fn decode_ring(bytes: &[u8]) -> Result<DeviceRing, prost::DecodeError> {
    DeviceRing::decode(bytes)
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
    fn device_ring_round_trip() {
        let start = DeviceRing {
            active: true,
            reason: "Find My Phone".into(),
        };
        let encoded = encode_ring(start.clone());
        let decoded = decode_ring(&encoded).expect("decode start ring");
        assert_eq!(decoded, start);

        let stop = DeviceRing {
            active: false,
            reason: "found".into(),
        };
        let decoded_stop = decode_ring(&encode_ring(stop.clone())).expect("decode stop ring");
        assert_eq!(decoded_stop, stop);

        assert!(
            advertisement()
                .record_type_urls
                .contains(&RING_TYPE_URL.to_string())
        );
    }
}
