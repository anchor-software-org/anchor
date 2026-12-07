//! Shared Layer 3 value types: operation IDs, display session IDs, and
//! observable operation lifecycle states.

use std::sync::atomic::{AtomicU64, Ordering};

/// Unique local identifier for a Wayland output (physical or virtual).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct OutputId(pub String);

/// Unique identifier for an active display-extension or mirroring session.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DisplaySessionId(pub u64);

/// Unique identifier for a user-initiated feature operation (clipboard send,
/// file transfer, SMS send, remote command).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct OperationId(pub u64);

/// Observable lifecycle for non-trivial feature operations.
/// "Bytes written to socket" must never be reported as `Completed`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationState {
    Queued,
    Sent,
    Accepted,
    Completed,
    Failed { reason: String },
    /// Connection dropped after send before remote acknowledgment arrived.
    /// Non-idempotent actions (SMS, commands) must surface this and never auto-retry.
    OutcomeUnknown,
}

pub(crate) struct IdGen(AtomicU64);

impl Default for IdGen {
    fn default() -> Self {
        Self::new()
    }
}

impl IdGen {
    pub const fn new() -> Self {
        Self(AtomicU64::new(1))
    }

    pub fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed)
    }
}
