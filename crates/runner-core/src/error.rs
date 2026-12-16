//! Errors whose formatting omits peer data and credentials.

use thiserror::Error;

use crate::secrets::McpError;

/// A failure opening, reading, or atomically replacing runner state.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum DiskError {
    /// The state is already locked by another runner.
    #[error("[runner-core] state file is already in use")]
    InUse,
    /// The state file or its lock could not be opened or read.
    #[error("[runner-core] could not open or read runner state")]
    Read,
    /// The replacement failed before it could become visible.
    #[error("[runner-core] could not replace runner state")]
    Write,
    /// The replacement may be visible but its durability could not be verified.
    #[error("[runner-core] runner state durability could not be verified")]
    CommitUncertain,
}

/// A failure starting or operating an agent session.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum AgentError {
    /// The agent process could not start or failed during the turn.
    #[error("[runner-core] agent process failed")]
    Failed,
    /// A Claude answer dropped again after the driver's continuation.
    #[error("[runner-core] the answer dropped again")]
    AnswerDropped,
    /// The saved conversation could not be resumed or forked.
    #[error("[runner-core] could not resume the saved conversation")]
    ResumeFailed,
    /// The agent or login kind is unavailable.
    #[error("[runner-core] agent is unavailable")]
    Unavailable,
    /// The agent program has no working machine login.
    #[error("[runner-core] agent program has no working login")]
    NoLogin,
}

/// An optional service could not produce its result.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
#[error("[runner-core] service request failed")]
pub struct ServiceError;

/// A runner setup, state, or connection failure.
#[derive(Debug, Error)]
pub enum Error {
    /// The private runner server could not start or exchange a local message.
    #[error("{0}")]
    Mcp(#[source] McpError),
    /// The typed settings are inconsistent.
    #[error("[runner-core] invalid runner setting {0}")]
    Settings(&'static str),
    /// The state is unreadable or violates its schema.
    #[error("[runner-core] invalid runner state")]
    InvalidState,
    /// A state operation failed.
    #[error("[runner-core] runner state operation failed")]
    Disk(#[from] DiskError),
    /// A wire value could not be represented.
    #[error("[runner-core] invalid protocol value")]
    Protocol(#[from] runner_protocol::error::Error),
    /// The transport failed to connect or exchange a frame.
    #[error("[runner-core] transport operation failed")]
    Transport(#[from] runner_transport::error::Error),
    /// The peer did not accept the offered stream or protocol version.
    #[error("[runner-core] invalid welcome")]
    Welcome,
    /// The backend sent a command without an available slot.
    #[error("[runner-core] command budget exhausted")]
    CommandBudget,
    /// The peer exceeded the connection's limit on outstanding cancellation requests.
    #[error("[runner-core] too many pending Stop results")]
    StopResults,
    /// The peer acknowledged an event outside the active stream or counter.
    #[error("[runner-core] invalid event confirmation")]
    Confirm,
    /// The new stream was saved and needs a fresh connection from the host.
    #[error("[runner-core] restart required after stream rotation")]
    RestartRequired,
    /// The transport ended before the handshake.
    #[error("[runner-core] transport closed during handshake")]
    Disconnected,
    /// A runner worker stopped unexpectedly.
    #[error("[runner-core] runner task failed")]
    Task,
    /// The runtime clock could not represent the current time.
    #[error("[runner-core] invalid clock time")]
    Clock,
    /// A trial release reached its deadline before its first welcome.
    #[error("[runner-core] release did not receive welcome in time")]
    UpdateConfirmation,
    /// Release activation or confirmation could not be completed.
    #[error("[runner-core] could not start or confirm the active release")]
    UpdateStartup,
    /// A value could not be safely used as persistent identity.
    #[error("[runner-core] unsafe persistent identity")]
    Identity,
}

impl From<McpError> for Error {
    fn from(error: McpError) -> Self {
        Self::Mcp(error)
    }
}
