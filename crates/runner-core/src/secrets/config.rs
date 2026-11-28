//! The launch settings of one agent process's runner server.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use runner_protocol::sensitive::SensitiveString;
use uuid::Uuid;

use crate::error::AgentError;

pub(super) const SOCKET_ENV: &str = "AGENT_RUNNER_SOCKET";
pub(super) const KEY_ENV: &str = "AGENT_RUNNER_KEY";

pub(super) type AgentEnvironment = BTreeMap<OsString, OsString>;

/// The private MCP server configuration supplied to an agent driver.
#[derive(Clone)]
pub struct RunnerMcp {
    command: PathBuf,
    socket: PathBuf,
    pub(super) key: Uuid,
    pub(super) environment: Arc<OnceLock<AgentEnvironment>>,
}

impl RunnerMcp {
    /// Reserved MCP server name used by agent drivers.
    pub const NAME: &str = "agent-runner";

    /// Create launch settings with a fresh key for one agent process.
    pub fn new(command: PathBuf, socket: PathBuf) -> Self {
        Self {
            command,
            socket,
            key: Uuid::new_v4(),
            environment: Arc::default(),
        }
    }

    /// The executable to use for the MCP subprocess.
    pub fn command(&self) -> &Path {
        &self.command
    }

    /// The arguments to pass to the executable.
    pub fn args(&self) -> [&'static str; 1] {
        ["mcp"]
    }

    /// The private Unix socket path owned by the runner.
    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    /// Export these variables to the agent and its MCP subprocess.
    pub fn env(&self) -> BTreeMap<String, SensitiveString> {
        BTreeMap::from([
            (
                SOCKET_ENV.to_owned(),
                SensitiveString::new(self.socket.to_string_lossy()),
            ),
            (KEY_ENV.to_owned(), self.key()),
        ])
    }

    /// Record the final environment before starting the agent process.
    /// Approved commands inherit this snapshot, with the approved values added.
    pub fn set_agent_environment(
        &self,
        environment: BTreeMap<OsString, OsString>,
    ) -> Result<(), AgentError> {
        self.environment
            .set(environment)
            .or(Err(AgentError::Failed))
    }

    pub(super) fn key(&self) -> SensitiveString {
        SensitiveString::new(self.key.to_string())
    }
}
