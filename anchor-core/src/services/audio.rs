use anchor_sdk::{PeerId, audio as proto};
use tokio::sync::watch;

/// Codec preference for bidirectional Anchor audio streams (`org.anchor.audio@1`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AudioCodecChoice {
    #[default]
    Opus,
    PcmS16Le,
}

impl AudioCodecChoice {
    pub fn to_proto(self) -> i32 {
        match self {
            Self::Opus => proto::AudioCodec::Opus as i32,
            Self::PcmS16Le => proto::AudioCodec::PcmS16le as i32,
        }
    }

    pub fn from_proto(value: i32) -> Self {
        if value == proto::AudioCodec::PcmS16le as i32 {
            Self::PcmS16Le
        } else {
            Self::Opus
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Opus => "Opus",
            Self::PcmS16Le => "PCM S16LE",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioState {
    pub mic_source_peer: Option<PeerId>,
    pub mic_muted: bool,
    pub mic_aec_enabled: bool,
    pub mic_codec: AudioCodecChoice,
    pub mic_sample_rate_hz: u32,
    pub mic_channels: u32,
    pub mic_bitrate_kbps: u32,
    pub mic_status: String,
    pub desktop_target_peer: Option<PeerId>,
    pub desktop_muted: bool,
    pub desktop_codec: AudioCodecChoice,
    pub desktop_sample_rate_hz: u32,
    pub desktop_channels: u32,
    pub desktop_bitrate_kbps: u32,
    pub desktop_status: String,
}

impl Default for AudioState {
    fn default() -> Self {
        Self {
            mic_source_peer: None,
            mic_muted: false,
            mic_aec_enabled: true,
            mic_codec: AudioCodecChoice::Opus,
            mic_sample_rate_hz: 48_000,
            mic_channels: 1,
            mic_bitrate_kbps: 64,
            mic_status: "Stopped".into(),
            desktop_target_peer: None,
            desktop_muted: false,
            desktop_codec: AudioCodecChoice::Opus,
            desktop_sample_rate_hz: 48_000,
            desktop_channels: 2,
            desktop_bitrate_kbps: 128,
            desktop_status: "Stopped".into(),
        }
    }
}

#[derive(Clone)]
pub struct AudioHandle {
    state_tx: watch::Sender<AudioState>,
    state_rx: watch::Receiver<AudioState>,
}

impl AudioHandle {
    pub fn new() -> Self {
        let (state_tx, state_rx) = watch::channel(AudioState::default());
        Self { state_tx, state_rx }
    }

    pub fn state(&self) -> AudioState {
        self.state_rx.borrow().clone()
    }

    pub fn watch(&self) -> watch::Receiver<AudioState> {
        self.state_rx.clone()
    }

    pub fn set_mic_source_peer(&self, peer: Option<PeerId>) {
        self.state_tx.send_modify(|s| {
            s.mic_source_peer = peer;
            if peer.is_none() {
                s.mic_status = "Stopped".into();
            }
        });
    }

    pub fn set_mic_muted(&self, muted: bool) {
        self.state_tx.send_modify(|s| s.mic_muted = muted);
    }

    pub fn set_mic_aec(&self, enabled: bool) {
        self.state_tx.send_modify(|s| s.mic_aec_enabled = enabled);
    }

    pub fn set_mic_codec(&self, codec: AudioCodecChoice) {
        self.state_tx.send_modify(|s| s.mic_codec = codec);
    }

    pub fn set_mic_status(&self, status: impl Into<String>) {
        self.state_tx.send_modify(|s| s.mic_status = status.into());
    }

    pub fn set_desktop_target_peer(&self, peer: Option<PeerId>) {
        self.state_tx.send_modify(|s| {
            s.desktop_target_peer = peer;
            if peer.is_none() {
                s.desktop_status = "Stopped".into();
            }
        });
    }

    pub fn set_desktop_muted(&self, muted: bool) {
        self.state_tx.send_modify(|s| s.desktop_muted = muted);
    }

    pub fn set_desktop_codec(&self, codec: AudioCodecChoice) {
        self.state_tx.send_modify(|s| s.desktop_codec = codec);
    }

    pub fn set_desktop_status(&self, status: impl Into<String>) {
        self.state_tx
            .send_modify(|s| s.desktop_status = status.into());
    }
}

impl Default for AudioHandle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_handle_tracks_both_directions_independently() {
        let handle = AudioHandle::new();
        let peer = PeerId([0x42; 32]);

        handle.set_mic_source_peer(Some(peer));
        handle.set_mic_muted(true);
        handle.set_mic_aec(false);
        handle.set_mic_codec(AudioCodecChoice::PcmS16Le);
        handle.set_mic_status("Streaming");

        handle.set_desktop_target_peer(Some(peer));
        handle.set_desktop_muted(false);
        handle.set_desktop_codec(AudioCodecChoice::Opus);
        handle.set_desktop_status("Streaming");

        let s = handle.state();
        assert_eq!(s.mic_source_peer, Some(peer));
        assert!(s.mic_muted);
        assert!(!s.mic_aec_enabled);
        assert_eq!(s.mic_codec, AudioCodecChoice::PcmS16Le);
        assert_eq!(s.mic_status, "Streaming");

        assert_eq!(s.desktop_target_peer, Some(peer));
        assert!(!s.desktop_muted);
        assert_eq!(s.desktop_codec, AudioCodecChoice::Opus);
        assert_eq!(s.desktop_status, "Streaming");

        handle.set_mic_source_peer(None);
        assert_eq!(handle.state().mic_status, "Stopped");
        assert_eq!(handle.state().desktop_target_peer, Some(peer));
    }

    #[test]
    fn codec_choice_roundtrips_proto() {
        assert_eq!(
            AudioCodecChoice::from_proto(AudioCodecChoice::Opus.to_proto()),
            AudioCodecChoice::Opus
        );
        assert_eq!(
            AudioCodecChoice::from_proto(AudioCodecChoice::PcmS16Le.to_proto()),
            AudioCodecChoice::PcmS16Le
        );
    }
}
