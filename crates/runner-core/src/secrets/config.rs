//! Runner helper commands and the launch settings of one agent process.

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

/// The executable and arguments used to start the runner's helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelperCommands {
    program: PathBuf,
    mcp_args: Vec<String>,
    git_credential_args: Vec<String>,
}

impl HelperCommands {
    /// Use the `mcp` and `git-credential` arguments of the `agent-runner` binary.
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            mcp_args: vec!["mcp".into()],
            git_credential_args: vec!["git-credential".into()],
        }
    }

    /// Replace the arguments used to start the MCP server.
    /// An empty list starts the executable without arguments.
    pub fn with_mcp_args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.mcp_args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Replace the arguments before the operation that Git appends.
    /// An empty list passes only the operation.
    pub fn with_git_credential_args(
        mut self,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.git_credential_args = args.into_iter().map(Into::into).collect();
        self
    }

    /// The executable shared by both helpers.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The arguments used to start the MCP server.
    pub fn mcp_args(&self) -> &[String] {
        &self.mcp_args
    }

    /// The arguments before the operation that Git appends.
    pub fn git_credential_args(&self) -> &[String] {
        &self.git_credential_args
    }

    pub(crate) fn set_program(&mut self, program: PathBuf) {
        self.program = program;
    }
}

/// The private MCP server configuration supplied to an agent driver.
#[derive(Clone)]
pub struct RunnerMcp {
    helpers: HelperCommands,
    socket: PathBuf,
    pub(super) key: Uuid,
    pub(super) environment: Arc<OnceLock<AgentEnvironment>>,
}

impl RunnerMcp {
    /// Reserved MCP server name used by agent drivers.
    pub const NAME: &str = "agent-runner";

    /// Create launch settings with the default helper arguments and a fresh key.
    pub fn new(command: PathBuf, socket: PathBuf) -> Self {
        Self::with_helpers(HelperCommands::new(command), socket)
    }

    /// Create launch settings with the given helper commands and a fresh key.
    pub fn with_helpers(helpers: HelperCommands, socket: PathBuf) -> Self {
        Self {
            helpers,
            socket,
            key: Uuid::new_v4(),
            environment: Arc::default(),
        }
    }

    /// The executable to use for the MCP subprocess.
    pub fn command(&self) -> &Path {
        self.helpers.program()
    }

    /// The arguments to pass to the MCP subprocess.
    pub fn args(&self) -> &[String] {
        self.helpers.mcp_args()
    }

    /// The commands used to start both runner helpers.
    pub fn helpers(&self) -> &HelperCommands {
        &self.helpers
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
