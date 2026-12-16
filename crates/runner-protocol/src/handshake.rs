//! Handshake messages, protocol versions, and negotiated capabilities.

use serde::{Deserialize, Serialize};

use crate::backend_tools::{BackendTool, BackendToolOffer};
use crate::credentials::LoginKind;
use crate::extensions::ExtensionName;
use crate::ids::{ProcessStartId, RootId, RunnerId, StreamId};
use crate::machine_login::MachineLogin;
use crate::turns::Agent;
use crate::wire::{Count, PositiveCount, True};

/// The protocol version of a runner or backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProtocolVersion(PositiveCount);

impl ProtocolVersion {
    /// Represent an offered or accepted version.
    pub const fn new(version: PositiveCount) -> Self {
        Self(version)
    }

    /// Get the version number.
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

/// The protocol version defined by this crate.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion(PositiveCount::ONE);

/// A capability defined by this version of the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KnownCapability {
    /// The runner can receive attachments.
    Attachments,
    /// File reports include entries from the context folder.
    ContextFolder,
    /// The runner can send listening-port reports.
    Ports,
    /// The runner can send skill reports and answer skill reads.
    Skills,
    /// The runner accepts on-demand update checks.
    Update,
    /// The runner answers machine login checks.
    MachineLogin,
}

/// An offered or accepted capability name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Capability {
    /// A capability this crate recognizes.
    Known(KnownCapability),
    /// A capability name from a newer participant.
    Unknown(String),
}

/// The release of the running build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    /// The release version.
    pub version: String,
    /// The Rust target triple.
    pub target: String,
    /// The release's sorted Cargo features.
    pub features: Vec<String>,
}

/// An agent that the runner can use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOffer {
    /// The agent program.
    pub agent: Agent,
    /// The agent program version.
    pub version: String,
    /// The gateway login kinds the runner can use with this agent.
    pub login_kinds: Vec<LoginKind>,
    /// The status of the agent's own login when the runner checks it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_login: Option<MachineLogin>,
}

/// The first message from the runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "hello", rename_all = "camelCase")]
pub struct Hello {
    /// The version offered for the connection.
    pub protocol_version: ProtocolVersion,
    /// The configured runner identity.
    pub runner_id: RunnerId,
    /// The stream of the state file.
    pub stream_id: StreamId,
    /// The identity of this process start.
    pub process_start_id: ProcessStartId,
    /// The release of the running build.
    pub release: Release,
    /// The agents that the runner can use.
    pub agents: Vec<AgentOffer>,
    /// The configured roots, with the repository first.
    pub roots: Vec<RootId>,
    /// The capabilities the runner offers.
    pub capabilities: Vec<Capability>,
    /// The extensions the runner offers.
    pub extensions: Vec<ExtensionName>,
    /// Ordinary commands the backend may send after accepting this budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_budget: Option<Count>,
    /// Note commands the backend may send after accepting this budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_budget: Option<Count>,
    /// Support for priority cancellation and budgeted record-creating Stops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_cancel: Option<True>,
}

/// The backend's acceptance of the connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "welcome", rename_all = "camelCase")]
pub struct Welcome<Tool = BackendTool> {
    /// The version accepted for the connection.
    pub protocol_version: ProtocolVersion,
    /// All protocol versions the backend accepts.
    pub accepted_protocol_versions: Vec<ProtocolVersion>,
    /// The stream of the hello.
    pub stream_id: StreamId,
    /// The highest stored event number, or zero.
    pub confirmed_through: Count,
    /// The offered capabilities that the backend accepts.
    pub capabilities: Vec<Capability>,
    /// The offered extensions that the backend accepts.
    pub extensions: Vec<ExtensionName>,
    /// The backend tools given to the runner.
    pub tools: Vec<Tool>,
    /// Echo of the runner's initial command budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_budget: Option<Count>,
    /// Echo of the runner's initial note budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_budget: Option<Count>,
    /// Support for priority cancellation and budgeted record-creating Stops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_cancel: Option<True>,
}

impl Welcome<BackendToolOffer> {
    /// Keep the valid tools and indicate whether any entries were discarded.
    pub fn into_accepted(self) -> (Welcome, bool) {
        let mut dropped = false;
        let tools = self
            .tools
            .into_iter()
            .filter_map(|tool| match tool {
                BackendToolOffer::Valid(tool) => Some(tool),
                BackendToolOffer::Invalid(()) => {
                    dropped = true;
                    None
                }
            })
            .collect();
        (
            Welcome {
                protocol_version: self.protocol_version,
                accepted_protocol_versions: self.accepted_protocol_versions,
                stream_id: self.stream_id,
                confirmed_through: self.confirmed_through,
                capabilities: self.capabilities,
                extensions: self.extensions,
                tools,
                command_budget: self.command_budget,
                notice_budget: self.notice_budget,
                stop_cancel: self.stop_cancel,
            },
            dropped,
        )
    }
}
