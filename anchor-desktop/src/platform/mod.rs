pub mod clipboard;
pub mod discovery;
pub mod single_instance;
pub mod sway;
pub mod tray;

/// Commands routed from the single-instance Unix socket or system tray to the GPUI main loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppCommand {
    Show,
    Hide,
    ToggleVisibility,
    Quit,
}
