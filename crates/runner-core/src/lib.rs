//! Runner orchestration, durable turn state, and agent interfaces.

mod agent;
mod disk;
mod error;
mod fake;
pub mod file_service;
mod filter;
pub mod git_credentials;
mod link;
pub mod revocation;
mod runtime;
mod secrets;
mod services;
mod settings;
mod state;
mod update;

/// Attribute for implementing the asynchronous runner traits.
pub use async_trait::async_trait;
/// Typed runner messages and their codec.
pub use runner_protocol as protocol;
/// The wire transports used by the runner.
pub use runner_transport as transport;

pub use agent::{
    AgentClose, AgentDriver, AgentEvent, AgentInput, AgentSession, AgentStart, ChildEvent, ChildId,
    Conversation, InputDisposition, ReplyOutput,
};
pub use disk::{Disk, FileDisk, MemoryDisk};
pub use error::{AgentError, DiskError, Error, ServiceError};
pub use fake::FakeDriver;
pub use filter::OutputFilter;
pub use runtime::stats::StatsSettings;
pub use runtime::{Runner, Runtime, Shutdown};
pub use secrets::{HelperCommands, McpError, McpServer, RunnerMcp, StdioMcp};
pub use services::{
    Clock, Connected, Connector, ExtensionStart, FileCheckpoint, FileReport, FileReporter,
    ReportRequest, Reporter, Services, StatsReader, SystemClock, TurnFiles,
};
pub use settings::{
    AgentProgram, AgentSettings, ConnectionSettings, FileSettings, Gate, RestoreSettings,
    RootSettings, RunnerSettings, Settings, TransportKind, UpdateSettings,
};

pub use update::{CheckOutcome, SwapError, UpdateError, Updater};
