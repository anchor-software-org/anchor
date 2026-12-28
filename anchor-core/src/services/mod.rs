//! Remaining Layer 3 typed actor handles:
//! - `SmsHandle` (non-idempotent: `OutcomeUnknown` on disconnect before ack)
//! - `CommandsHandle` (non-idempotent: `OutcomeUnknown` on disconnect before ack)
//! - `CameraHandle` (`LinkPreference::QuicOnly`, explicit source `PeerId`)
//! - `NotificationsHandle` (tagged with `source_peer: PeerId`)
//! - `MediaHandle` (`MediaTarget::Local` or `MediaTarget::Peer(PeerId)`)
//! - `ThemesHandle` (theme catalog sync over `org.anchor.device@1`)
//! - `SystemHandle` (environment capabilities & structured log ring)

pub mod audio;
pub mod camera;
pub mod commands;
pub mod media;
pub mod notifications;
pub mod sms;
pub mod system;
pub mod themes;

pub use audio::{AudioCodecChoice, AudioHandle, AudioState};
pub use camera::{CameraHandle, CameraState};
pub use commands::{
    CommandError, CommandsHandle, CommandsState, RemoteCommandRun, RunningCommand, SavedCommand,
};
pub use media::{MediaHandle, MediaState, MediaTarget, MediaTrack};
pub use notifications::{NotificationItem, NotificationsHandle};
pub use sms::{
    PendingSms, SmsAttachmentPreview, SmsChatMessage, SmsError, SmsHandle, SmsState,
    SmsThreadMessages, SmsThreadSummary,
};
pub use system::{
    CapabilityStatus, CliAccess, DesktopSettings, EnvironmentCapabilities, LinkPriorityPolicy, SessionKind,
    SystemHandle, SystemState, WindowControlsMode, no_setting,
};
pub use themes::{RemoteThemeCatalog, SyncedThemeEntry, ThemesHandle, ThemesState};
