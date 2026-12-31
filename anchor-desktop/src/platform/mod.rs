mod album_art;
pub mod audio;
pub mod bluetooth;
pub mod camera;
pub mod capabilities;
pub mod clipboard;
pub mod discovery;
pub mod display_stream;
pub mod gamescope;
pub mod hyprland;
pub mod input;
pub mod media;
pub mod notifications;
pub mod portal;
pub mod single_instance;
pub mod sway;
#[cfg(feature = "window")]
pub mod tray;

/// Commands routed from the single-instance Unix socket or system tray to the GPUI main loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppCommand {
    Show,
    Hide,
    ToggleVisibility,
    Quit,
}
