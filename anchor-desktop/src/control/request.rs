use std::path::PathBuf;

use anchor_core::CliAccess;
use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

/// Open Anchor, or control the one that is running.
#[derive(Debug, Parser)]
#[command(name = "anchor", version)]
pub struct Cli {
    /// Print results as JSON
    #[arg(long, global = true)]
    pub json: bool,
    /// Run without a window, as in SteamOS Game Mode
    #[arg(long)]
    pub no_window: bool,
    #[command(subcommand)]
    pub request: Option<Request>,
}

/// A command, as typed and as sent to the running Anchor.
#[derive(Clone, Debug, PartialEq, Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Show whether Anchor is running and connected
    Status,
    /// List paired devices
    Devices,
    /// List devices waiting to be paired, or answer one. Only without a window
    Pair {
        #[command(subcommand)]
        action: Option<PairAction>,
    },
    /// Send files to a device
    Send {
        /// Files to send
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Device name or ID, if more than one is connected
        #[arg(long, short)]
        device: Option<String>,
    },
    /// Control what a device is playing
    Media {
        action: MediaAction,
        /// Device name or ID, if more than one is connected
        #[arg(long, short)]
        device: Option<String>,
    },
    /// Show this PC's screen on a device
    Stream {
        #[command(subcommand)]
        action: StreamAction,
    },
    /// List settings, or show or change one
    Settings {
        #[command(subcommand)]
        action: Option<SettingsAction>,
    },
    /// List themes, or show or change one
    Theme {
        #[command(subcommand)]
        action: Option<ThemeAction>,
    },
    /// Show the window
    Show,
    /// Hide the window
    Hide,
    /// Quit Anchor
    Quit,
}

#[derive(Clone, Debug, PartialEq, Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairAction {
    /// Pair with a device that is waiting
    Approve {
        /// Its name or code, if more than one is waiting
        device: Option<String>,
    },
    /// Turn a waiting device away
    Reject {
        /// Its name or code, if more than one is waiting
        device: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaAction {
    Play,
    Pause,
    Next,
    Previous,
}

#[derive(Clone, Debug, PartialEq, Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamAction {
    /// Start a stream and wait until the device shows it
    Start {
        /// Device name or ID, if more than one is connected
        #[arg(long, short)]
        device: Option<String>,
        /// Display to show, such as HDMI-A-1. The last one shown if left out
        #[arg(long)]
        display: Option<String>,
    },
    /// Stop a stream and wait until the screen is no longer captured
    Stop {
        /// Device name or ID, if more than one is streaming
        #[arg(long, short)]
        device: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsAction {
    /// Show one setting
    Get { name: String },
    /// Change one setting
    Set { name: String, value: String },
}

#[derive(Clone, Debug, PartialEq, Subcommand, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeAction {
    /// Print a theme as JSON, which can be saved and imported
    Get {
        /// The active theme if left out
        id: Option<String>,
    },
    /// Use a theme
    Apply { id: String },
    /// Copy the active theme under a new name and use the copy
    Create { name: String },
    /// Add a theme from a JSON file, or replace the one with the same ID
    Import { file: PathBuf },
    /// Change a color of the active theme. A built-in theme is copied first
    Set {
        color: String,
        /// Such as #88C0D0
        value: String,
    },
    /// Delete a theme you added
    Delete { id: String },
}

impl Request {
    /// The access a command needs. Every command must be listed here.
    pub fn access(&self) -> CliAccess {
        match self {
            Self::Status
            | Self::Devices
            | Self::Pair { .. }
            | Self::Send { .. }
            | Self::Media { .. }
            | Self::Stream { .. }
            | Self::Settings { .. }
            | Self::Theme { .. }
            | Self::Show
            | Self::Hide
            | Self::Quit => CliAccess::Basic,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse() {
        let parse = |args: &str| Cli::try_parse_from(args.split(' ')).map(|cli| cli.request);
        assert_eq!(parse("anchor").unwrap(), None);
        assert!(Cli::try_parse_from(["anchor", "--no-window"]).unwrap().no_window);
        assert_eq!(
            parse("anchor pair approve Phone").unwrap(),
            Some(Request::Pair {
                action: Some(PairAction::Approve {
                    device: Some("Phone".into()),
                }),
            })
        );
        assert_eq!(
            parse("anchor send a.jpg b.jpg --device tab").unwrap(),
            Some(Request::Send {
                files: vec!["a.jpg".into(), "b.jpg".into()],
                device: Some("tab".into()),
            })
        );
        assert_eq!(
            parse("anchor settings set encode_fps 30").unwrap(),
            Some(Request::Settings {
                action: Some(SettingsAction::Set {
                    name: "encode_fps".into(),
                    value: "30".into(),
                }),
            })
        );
        assert_eq!(parse("anchor theme").unwrap(), Some(Request::Theme { action: None }));
        assert_eq!(
            parse("anchor theme set accent #88C0D0").unwrap(),
            Some(Request::Theme {
                action: Some(ThemeAction::Set {
                    color: "accent".into(),
                    value: "#88C0D0".into(),
                }),
            })
        );
        assert_eq!(
            parse("anchor stream start --device tab --display HDMI-A-1").unwrap(),
            Some(Request::Stream {
                action: StreamAction::Start {
                    device: Some("tab".into()),
                    display: Some("HDMI-A-1".into()),
                },
            })
        );
        assert_eq!(
            parse("anchor stream stop").unwrap(),
            Some(Request::Stream { action: StreamAction::Stop { device: None } })
        );
        for bad in ["anchor stream", "anchor stream pause", "anchor stream stop --display DP-1", "anchor theme set accent", "anchor settings set encode_fps", "anchor send", "anchor media louder", "anchor nope"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
