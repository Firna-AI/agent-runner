//! Receiver errors that omit credentials and untrusted wire data.

use thiserror::Error;

/// A backend storage operation failed. Details stay with the store implementation.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
#[error("[runner-receiver] storage operation failed")]
pub struct StoreError;

/// A connection, handshake, receipt, or command failure.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum Error {
    /// The first message was missing or was not a valid hello.
    #[error("[runner-receiver] expected hello as the first message")]
    ExpectedHello,
    /// This receiver cannot read the offered protocol version.
    #[error("[runner-receiver] unsupported protocol version {offered}")]
    UnsupportedVersion {
        /// The offered version number.
        offered: u64,
    },
    /// The backend declined the runner's handshake.
    #[error("[runner-receiver] backend declined the runner connection")]
    Rejected,
    /// The connection sent a message outside the runner-to-backend direction.
    #[error("[runner-receiver] unexpected message after welcome")]
    UnexpectedMessage,
    /// A runner grant was empty, failed to decode, or would overflow the command budget.
    #[error("[runner-receiver] invalid command budget grant")]
    InvalidCommandBudget,
    /// A malformed message could not be tied to a numbered event.
    #[error("[runner-receiver] could not read the numbered event identity")]
    UnreadableEvent,
    /// An event named a stream other than the one that was accepted.
    #[error("[runner-receiver] event is outside the accepted stream")]
    WrongStream,
    /// A numbered event arrived ahead of the next position in the stream.
    #[error("[runner-receiver] event {received} follows a gap after {confirmed_through}")]
    EventGap {
        /// The first event received after the gap.
        received: u64,
        /// The last contiguous receipt.
        confirmed_through: u64,
    },
    /// The command requires a capability absent from the welcome.
    #[error("[runner-receiver] command capability was not accepted")]
    CapabilityNotAccepted,
    /// The command belongs to an extension that this connection did not accept.
    #[error("[runner-receiver] command extension was not negotiated")]
    ExtensionNotActive,
    /// The command targeted a read-only subagent thread.
    #[error("[runner-receiver] subagent threads are read-only")]
    ReadOnlyThread,
    /// The receiver already recorded the end of the target turn.
    #[error("[runner-receiver] the target turn has ended")]
    TurnEnded,
    /// The accepted connection has ended.
    #[error("[runner-receiver] connection is closed")]
    Closed,
    /// The transport failed.
    #[error("[runner-receiver] transport failed")]
    Transport(#[from] runner_transport::error::Error),
    /// A command could not be encoded before registration.
    #[error("[runner-receiver] command encoding failed")]
    CommandEncoding(#[source] runner_protocol::error::Error),
    /// The backend could not complete a storage operation.
    #[error("[runner-receiver] runner storage failed")]
    Store(#[from] StoreError),
}
