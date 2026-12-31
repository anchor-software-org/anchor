pub mod anchorapp {
    pub mod settings {
        use std::sync::OnceLock;

        static SETTINGS: OnceLock<AppSettings> = OnceLock::new();

        pub fn init_settings() {
            let _ = SETTINGS.set(AppSettings::default());
        }

        pub fn settings() -> &'static AppSettings {
            SETTINGS.get_or_init(AppSettings::default)
        }

        #[derive(Clone, Debug, Default)]
        pub struct AppSettings {
            pub capture: CaptureSettings,
            pub encoding: EncodingSettings,
        }

        #[derive(Clone, Debug)]
        pub struct CaptureSettings {
            pub backend: String,
            pub default_output: Option<usize>,
            pub output_refresh_interval_secs: u64,
            pub stats_log_interval_frames: u64,
        }

        impl Default for CaptureSettings {
            fn default() -> Self {
                Self {
                    backend: "wayland_screencopy".into(),
                    default_output: None,
                    output_refresh_interval_secs: 2,
                    stats_log_interval_frames: 60,
                }
            }
        }

        #[derive(Clone, Debug)]
        pub struct EncodingSettings {
            pub bitrate_bps: usize,
            pub fps: u32,
            pub gop_size: u32,
            pub max_b_frames: i32,
            pub rate_control: String,
            pub low_power: bool,
            pub x264_preset: String,
            pub x264_tune: String,
            pub hw_pool_size: u32,
            pub async_depth: u32,
            pub profile: String,
            pub level: String,
            pub scale_mode: String,
            pub coder: String,
            pub qp: u32,
            pub maxrate_bps: usize,
            pub bufsize_bits: usize,
            pub max_frame_size_bytes: usize,
            pub pacing_utilization_percent: usize,
            pub x264_threads: u32,
            pub vaapi_device: String,
        }

        impl Default for EncodingSettings {
            fn default() -> Self {
                Self {
                    bitrate_bps: 15_000_000,
                    fps: 60,
                    gop_size: 300,
                    max_b_frames: 0,
                    rate_control: "VBR".into(),
                    low_power: true,
                    x264_preset: "ultrafast".into(),
                    x264_tune: "zerolatency".into(),
                    hw_pool_size: 20,
                    async_depth: 2,
                    profile: "auto".into(),
                    level: "auto".into(),
                    scale_mode: "hq".into(),
                    coder: "cabac".into(),
                    qp: 0,
                    maxrate_bps: 0,
                    bufsize_bits: 0,
                    max_frame_size_bytes: 64_000,
                    pacing_utilization_percent: 98,
                    x264_threads: 4,
                    vaapi_device: "auto".into(),
                }
            }
        }
    }
}

pub mod metrics;

pub mod anchorwayland;
pub mod control;
pub mod host;
pub mod platform;
#[cfg(feature = "window")]
pub mod ui;
