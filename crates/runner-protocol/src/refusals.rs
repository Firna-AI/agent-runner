//! Receiver refusal records used to advance an event cursor.

use serde::{Deserialize, Serialize};

use crate::ids::StreamId;
use crate::wire::{PositiveCount, True};

/// Why the receiver refused an event for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalReason {
    /// The envelope passed the event limit.
    TooLarge,
    /// The event was unreadable or unknown.
    Invalid,
    /// The event named an unknown turn.
    TurnNotActive,
}

/// A receiver record for a refused event. It carries no original payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusalMarker {
    /// The stream that sent the event.
    pub stream_id: StreamId,
    /// The refused event's position in the stream.
    pub event_number: PositiveCount,
    /// The event type, or unknown when unreadable.
    pub event_type: String,
    /// Why the receiver refused the event.
    pub reason: RefusalReason,
    /// Marks a refused replacement report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_failed: Option<True>,
}
