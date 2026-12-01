//! Durable receipt records and connection notifications for the backend.

use runner_protocol::envelope::EventEnvelope;
use runner_protocol::events::BuiltinEvent;
use runner_protocol::extensions::ExtensionEvent;
use runner_protocol::ids::StreamId;
use runner_protocol::refusals::RefusalMarker;
use runner_protocol::replies::Reply;
use runner_protocol::turn_events::TurnContext;
use runner_protocol::wire::PositiveCount;
use serde::{Deserialize, Serialize};

/// One durable position of the outbox, including intermediate tool parts.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredReceipt {
    /// The stream that supplied the event.
    pub stream_id: StreamId,
    /// The committed event position.
    pub event_number: PositiveCount,
    /// The event to publish. Intermediate tool parts are kept in assembly state.
    pub delivery: Option<EventDelivery>,
}

/// A committed event and its effect on the turn lifecycle.
#[derive(Clone, Serialize, Deserialize)]
pub struct EventDelivery {
    /// The typed event or the marker stored in its place.
    pub event: StoredEvent,
    /// The turn whose first end was recorded by this receipt, if any.
    pub ended_turn: Option<TurnContext>,
}

/// The published form of a committed numbered event.
#[derive(Clone, Serialize, Deserialize)]
pub enum StoredEvent {
    /// An event defined by the runner protocol.
    Builtin(EventEnvelope<BuiltinEvent>),
    /// An event for a negotiated extension handler.
    Extension(EventEnvelope<ExtensionEvent>),
    /// A permanent refusal with no original payload.
    Refused(RefusalMarker),
}

/// A notification from an accepted connection.
pub enum Received {
    /// A newly stored event or refusal.
    Event(EventDelivery),
    /// A connection-local reply, outside the outbox and storage.
    Reply(Reply),
}
