//! Backend connection handling, event delivery, and runner commands.

mod acceptance;
mod budget;
mod command;
mod connection;
mod delivery;
mod error;
mod event_hints;
mod incoming;
mod memory;
mod receiver;
mod report_parts;
mod reports;
mod secrets;
mod stop;
mod store;
mod tool_parts;
mod turns;

/// Attribute for implementing the async receiver traits.
pub use async_trait::async_trait;
/// The runner wire types and codec.
pub use runner_protocol as protocol;
/// Connection framing and accepted transports.
pub use runner_transport as transport;

pub use acceptance::{Acceptance, WelcomeOptions};
pub use command::{CommandPreparation, CommandSender, ThreadCommand};
pub use delivery::{EventDelivery, Received, StoredEvent, StoredReceipt};
pub use error::{Error, StoreError};
pub use incoming::IncomingEvent;
pub use memory::MemoryStore;
pub use receiver::Receiver;
pub use store::{RunnerState, RunnerStore, StoreOutcome, StreamPosition};
pub use turns::TurnStatus;

#[cfg(test)]
#[path = "_tests_/mod.rs"]
mod tests;
