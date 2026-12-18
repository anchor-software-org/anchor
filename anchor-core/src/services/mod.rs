//! Remaining Layer 3 typed actor handles:
//! - `SmsHandle` (non-idempotent: `OutcomeUnknown` on disconnect before ack)
//! - `CommandsHandle` (non-idempotent: `OutcomeUnknown` on disconnect before ack)
//! - `CameraHandle` (`LinkPreference::QuicOnly`, explicit source `PeerId`)
//! - `NotificationsHandle` (tagged with `source_peer: PeerId`)
//! - `MediaHandle` (`MediaTarget::Local` or `MediaTarget::Peer(PeerId)`)
//! - `ThemesHandle` (theme catalog sync over `org.anchor.device@1`)
//! - `DeviceHandle` (Find My Phone / remote ring over `org.anchor.device@1`)
//! - `SystemHandle` (environment capabilities & structured log ring)

pub mod camera;
pub mod commands;
pub mod device;
pub mod media;
pub mod notifications;
pub mod sms;
pub mod system;
pub mod themes;

pub use camera::{CameraHandle, CameraState};
pub use commands::{
    CommandError, CommandsHandle, CommandsState, RemoteCommandRun, RunningCommand, SavedCommand,
};
pub use device::{DeviceHandle, DeviceState};
pub use media::{MediaHandle, MediaState, MediaTarget, MediaTrack};
pub use notifications::{NotificationItem, NotificationsHandle};
pub use sms::{
    PendingSms, SmsAttachmentPreview, SmsChatMessage, SmsError, SmsHandle, SmsState,
    SmsThreadMessages, SmsThreadSummary,
};
pub use system::{
    CapabilityStatus, DesktopSettings, EnvironmentCapabilities, LinkPriorityPolicy, SessionKind,
    SystemHandle, SystemState, WindowControlsMode,
};
pub use themes::{RemoteThemeCatalog, SyncedThemeEntry, ThemesHandle, ThemesState};
