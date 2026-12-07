//! Composition of the supported agent programs.

use std::path::PathBuf;
use std::sync::Arc;

use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::turns::Agent;
use runner_core::{AgentDriver, AgentError, AgentSession, AgentStart, Settings, async_trait};

use crate::agent_processes::AgentProcesses;
use crate::program::Program;
use crate::storage::Storage;
use crate::{claude, codex};

/// The Claude version the driver checks with `--version` and offers in `hello`.
pub const CLAUDE_VERSION: &str = "2.1.318";

/// The Codex version the driver checks with `--version` and offers in `hello`.
pub const CODEX_VERSION: &str = "0.170.0";

/// The process driver for the configured agent programs.
pub struct Driver {
    claude: Option<Program>,
    codex: Option<Program>,
    directory: PathBuf,
    storage: Option<Arc<Storage>>,
    processes: AgentProcesses,
}

impl Driver {
    /// Discover the installed programs and prepare the runner's private storage.
    pub async fn discover(settings: &Settings) -> Result<Self, AgentError> {
        let directory = settings
            .roots
            .first()
            .ok_or(AgentError::Failed)?
            .path
            .clone();
        let (claude, codex) = tokio::join!(
            Program::probe(
                Agent::Claude,
                settings.agents.claude.path.as_ref(),
                CLAUDE_VERSION
            ),
            Program::probe(
                Agent::Codex,
                settings.agents.codex.path.as_ref(),
                CODEX_VERSION
            ),
        );
        let enabled = claude.is_some() || codex.is_some();
        let storage = Storage::open(&settings.runner.state_file, enabled)
            .await?
            .map(Arc::new);
        Ok(Self {
            claude,
            codex,
            directory,
            storage,
            processes: AgentProcesses::default(),
        })
    }

    /// Register this driver's agent processes with the supplied force-stop handle.
    pub fn with_processes(mut self, processes: AgentProcesses) -> Self {
        self.processes = processes;
        self
    }
}

#[async_trait]
impl AgentDriver for Driver {
    fn offers(&self) -> Vec<AgentOffer> {
        self.claude
            .iter()
            .chain(&self.codex)
            .map(Program::offer)
            .collect()
    }

    async fn start(&self, request: AgentStart) -> Result<Box<dyn AgentSession>, AgentError> {
        if self.processes.is_stopped() {
            return Err(AgentError::Failed);
        }
        let storage = self.storage.clone().ok_or(AgentError::Unavailable)?;
        match request.choice.agent {
            Agent::Claude => {
                let program = self.claude.as_ref().ok_or(AgentError::Unavailable)?;
                claude::start(program, &self.directory, storage, &self.processes, request).await
            }
            Agent::Codex => {
                let program = self.codex.as_ref().ok_or(AgentError::Unavailable)?;
                codex::start(program, &self.directory, storage, &self.processes, request).await
            }
        }
    }
}
