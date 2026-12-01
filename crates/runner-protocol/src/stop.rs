//! Connection-local cancellation of a turn already received by the runner.

use serde::{Deserialize, Serialize};

use crate::turns::TurnControl;
use crate::wire::PositiveCount;

/// Maximum number of cancellation requests awaiting results on one connection.
pub const MAX_STOP_REQUESTS: usize = 32;

/// Cancel a pending or running turn without creating a record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "stop.cancel")]
pub struct StopCancel {
    /// The connection-local request number.
    pub request: PositiveCount,
    /// The turn and original Stop command identity.
    #[serde(flatten)]
    pub stop: TurnControl,
}

/// Whether the runner could signal a pending or running turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "stop.cancel.result")]
pub struct StopCancelResult {
    /// The connection-local request number from `stop.cancel`.
    pub request: PositiveCount,
    /// Whether the Stop was previously handled or signalled the turn.
    pub known: bool,
}
