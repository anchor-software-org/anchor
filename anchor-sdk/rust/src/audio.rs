//! Typed bidirectional audio control/status records (`org.anchor.audio@1`).
//! Encoded/PCM audio frames use negotiated QUIC datagram flows (`FRAME_KIND_AUDIO = 4`).

use crate::v2::{self, CapabilityAdvertisement, EndpointAdvertisement};
use prost::Message;

pub const ENDPOINT_ID: &str = "io.anchor.desktop";
pub const CAPABILITY_NAME: &str = "org.anchor.audio";
pub const CAPABILITY_MAJOR: u32 = 1;

pub const START_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.audio.AudioStart";
pub const STOP_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.audio.AudioStop";
pub const STATUS_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.audio.AudioStatus";
pub const CODEC_CONFIG_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.audio.AudioCodecConfig";
pub const CONTROL_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.audio.AudioControl";
/// The protobuf type URL used to identify fixed-header audio datagram flows.
pub const FRAME_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.audio.AudioFrame";

pub type AudioDirection = v2::capabilities::audio::AudioDirection;
pub type AudioCodec = v2::capabilities::audio::AudioCodec;
pub type AudioStreamState = v2::capabilities::audio::AudioStreamState;
pub type AudioStart = v2::capabilities::audio::AudioStart;
pub type AudioStop = v2::capabilities::audio::AudioStop;
pub type AudioStatus = v2::capabilities::audio::AudioStatus;
pub type AudioCodecConfig = v2::capabilities::audio::AudioCodecConfig;
pub type AudioControl = v2::capabilities::audio::AudioControl;

pub fn advertisement() -> CapabilityAdvertisement {
    CapabilityAdvertisement {
        name: CAPABILITY_NAME.into(),
        major: CAPABILITY_MAJOR,
        record_type_urls: vec![
            START_TYPE_URL.into(),
            STOP_TYPE_URL.into(),
            STATUS_TYPE_URL.into(),
            CODEC_CONFIG_TYPE_URL.into(),
            CONTROL_TYPE_URL.into(),
            FRAME_TYPE_URL.into(),
        ],
        supports_datagrams: true,
    }
}

pub fn endpoint_advertisement() -> EndpointAdvertisement {
    EndpointAdvertisement {
        endpoint_id: ENDPOINT_ID.into(),
        capabilities: vec![advertisement()],
    }
}

pub fn encode_start(start: AudioStart) -> Vec<u8> {
    start.encode_to_vec()
}

pub fn decode_start(bytes: &[u8]) -> Result<AudioStart, prost::DecodeError> {
    AudioStart::decode(bytes)
}

pub fn encode_stop(stop: AudioStop) -> Vec<u8> {
    stop.encode_to_vec()
}

pub fn decode_stop(bytes: &[u8]) -> Result<AudioStop, prost::DecodeError> {
    AudioStop::decode(bytes)
}

pub fn encode_status(status: AudioStatus) -> Vec<u8> {
    status.encode_to_vec()
}

pub fn decode_status(bytes: &[u8]) -> Result<AudioStatus, prost::DecodeError> {
    AudioStatus::decode(bytes)
}

pub fn encode_codec_config(config: AudioCodecConfig) -> Vec<u8> {
    config.encode_to_vec()
}

pub fn decode_codec_config(bytes: &[u8]) -> Result<AudioCodecConfig, prost::DecodeError> {
    AudioCodecConfig::decode(bytes)
}

pub fn encode_control(control: AudioControl) -> Vec<u8> {
    control.encode_to_vec()
}

pub fn decode_control(bytes: &[u8]) -> Result<AudioControl, prost::DecodeError> {
    AudioControl::decode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_advertisement_includes_all_type_urls_and_datagrams() {
        let ad = advertisement();
        assert_eq!(ad.name, CAPABILITY_NAME);
        assert_eq!(ad.major, CAPABILITY_MAJOR);
        assert!(ad.supports_datagrams);
        assert!(ad.record_type_urls.contains(&START_TYPE_URL.to_string()));
        assert!(ad.record_type_urls.contains(&STOP_TYPE_URL.to_string()));
        assert!(ad.record_type_urls.contains(&STATUS_TYPE_URL.to_string()));
        assert!(ad.record_type_urls.contains(&CODEC_CONFIG_TYPE_URL.to_string()));
        assert!(ad.record_type_urls.contains(&CONTROL_TYPE_URL.to_string()));
        assert!(ad.record_type_urls.contains(&FRAME_TYPE_URL.to_string()));
    }

    #[test]
    fn audio_records_roundtrip() {
        let start = AudioStart {
            direction: AudioDirection::PhoneToDesktop as i32,
            codec: AudioCodec::Opus as i32,
            sample_rate_hz: 48_000,
            channels: 1,
            frame_duration_ms: 20,
            target_bitrate_kbps: 64,
            aec_enabled: true,
            target_node: String::new(),
        };
        assert_eq!(decode_start(&encode_start(start.clone())).unwrap(), start);

        let stop = AudioStop {
            direction: AudioDirection::DesktopToPhone as i32,
        };
        assert_eq!(decode_stop(&encode_stop(stop.clone())).unwrap(), stop);

        let status = AudioStatus {
            direction: AudioDirection::PhoneToDesktop as i32,
            state: AudioStreamState::Streaming as i32,
            codec: AudioCodec::PcmS16le as i32,
            sample_rate_hz: 48_000,
            channels: 1,
            bitrate_kbps: 768,
            muted: false,
            error_message: String::new(),
        };
        assert_eq!(
            decode_status(&encode_status(status.clone())).unwrap(),
            status
        );

        let cfg = AudioCodecConfig {
            direction: AudioDirection::DesktopToPhone as i32,
            codec: AudioCodec::Opus as i32,
            config_id: 7,
            sample_rate_hz: 48_000,
            channels: 2,
            frame_duration_ms: 20,
            codec_config: vec![0x4f, 0x70, 0x75, 0x73],
        };
        assert_eq!(
            decode_codec_config(&encode_codec_config(cfg.clone())).unwrap(),
            cfg
        );

        let control = AudioControl {
            kind: v2::capabilities::audio::audio_control::Kind::SetMute as i32,
            direction: AudioDirection::PhoneToDesktop as i32,
            muted: true,
            aec_enabled: true,
            gain: 1.0,
            codec: AudioCodec::Opus as i32,
            sample_rate_hz: 48_000,
            channels: 1,
            target_bitrate_kbps: 64,
        };
        assert_eq!(
            decode_control(&encode_control(control.clone())).unwrap(),
            control
        );
    }
}
