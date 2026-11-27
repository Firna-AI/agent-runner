//! Numbered event envelopes and contiguous acknowledgments.

use serde::{Deserialize, Serialize};

use crate::events::Event;
use crate::ids::StreamId;
use crate::wire::{Count, PositiveCount, Timestamp};

/// The identity and creation time of a numbered event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventHeader {
    /// The numbered stream.
    pub stream_id: StreamId,
    /// The one-based event number in the stream.
    pub event_number: PositiveCount,
    /// When the runner created the event.
    pub occurred_at: Timestamp,
}

/// An event with the metadata needed to persist, send, and confirm it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "event", rename_all = "camelCase")]
pub struct EventEnvelope<E = Event> {
    /// The stream, position, and occurrence time.
    #[serde(flatten)]
    pub header: EventHeader,
    /// The original event payload.
    pub event: E,
}

/// The backend's confirmation of a contiguous range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "confirm", rename_all = "camelCase")]
pub struct Confirm {
    /// The stream that the backend stored.
    pub stream_id: StreamId,
    /// The highest event number stored with no gap.
    pub through_event_number: Count,
}
