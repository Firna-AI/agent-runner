//! Typed requests and results for the private socket.

use std::collections::BTreeSet;

use runner_protocol::backend_tools::BackendTool;
use runner_protocol::ids::{BackendToolName, SecretName};
use runner_protocol::sensitive::{JsonObject, SensitiveString};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub(crate) const SECRET_TOOL: &str = "run_with_secrets";

#[derive(Serialize, Deserialize)]
pub(super) struct SocketRequest {
    pub(super) key: SensitiveString,
    pub(super) operation: Operation,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(super) enum Operation {
    List,
    GitCredential,
    Secret {
        input: SecretInput,
    },
    Backend {
        name: BackendToolName,
        input: JsonObject,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) struct SecretInput {
    pub(super) secrets: Vec<SecretName>,
    pub(super) command: String,
    pub(super) reason: Option<String>,
}

impl SecretInput {
    pub(super) fn validate(&self) -> Result<(), ToolError> {
        let mut seen = BTreeSet::new();
        if self.secrets.iter().any(|name| !seen.insert(name)) {
            return Err(ToolError::SecretNames);
        }
        if self.command.contains('\0') {
            return Err(ToolError::InvalidCommand);
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub(super) enum SocketReply {
    Tools(Vec<BackendTool>),
    Secret(SecretReply),
    Backend(BackendReply),
    GitCredential(Option<SensitiveString>),
    Error(ToolError),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum SecretReply {
    Ran(RunOutput),
    NoRun(WithoutRun),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub(super) enum WithoutRun {
    Denied {
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    Expired,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunOutput {
    pub(super) exit_code: i32,
    pub(super) stdout: String,
    pub(super) stderr: String,
    pub(super) omitted_stdout_bytes: u64,
    pub(super) omitted_stderr_bytes: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct BackendReply {
    pub(super) text: String,
    pub(super) is_error: bool,
}

#[derive(Debug, Clone, Copy, Error, Serialize, Deserialize)]
pub(super) enum ToolError {
    #[error("[runner-core/mcp] the agent process key is invalid or expired")]
    Unauthorized,
    #[error("[runner-core/mcp] use distinct environment variable names for secrets")]
    SecretNames,
    #[error("[runner-core/mcp] the command cannot be sent for approval as written")]
    InvalidCommand,
    #[error("[runner-core/mcp] unknown backend tool")]
    UnknownTool,
    #[error("[runner-core/mcp] the turn has ended")]
    TurnEnded,
    #[error("[runner-core/mcp] the driver has not recorded the agent environment")]
    Environment,
    #[error("[runner-core/mcp] request exceeds the event size limit")]
    TooLarge,
    #[error("[runner-core/mcp] the approved command could not run")]
    RunFailed,
    #[cfg_attr(
        target_os = "linux",
        error(
            "[runner-core/mcp] approved commands require writable cgroup v2 delegation with cgroup.kill"
        )
    )]
    #[cfg_attr(
        not(target_os = "linux"),
        error("[runner-core/mcp] approved commands with secrets are unavailable on this platform")
    )]
    ScopeUnavailable,
    #[error("[runner-core/mcp] the runner could not handle the request")]
    Unavailable,
}
