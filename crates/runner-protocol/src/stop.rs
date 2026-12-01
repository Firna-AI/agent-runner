//! Connection-local cancellation of a turn already received by the runner.

use serde::{Deserialize, Serialize};

use crate::turn_events::TurnContext;
use crate::wire::PositiveCount;

/// Cancel a pending or running turn without creating a record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "stop.cancel")]
pub struct StopCancel {
    /// The connection-local request number.
    pub request: PositiveCount,
    /// The turn to cancel.
    #[serde(flatten)]
    pub turn: TurnContext,
}

/// Whether the runner could signal a pending or running turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "stop.cancel.result")]
pub struct StopCancelResult {
    /// The connection-local request number from `stop.cancel`.
    pub request: PositiveCount,
    /// Whether the target had a cancellation signal.
    pub known: bool,
}
