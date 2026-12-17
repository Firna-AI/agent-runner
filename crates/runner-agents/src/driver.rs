//! Composition of the supported agent programs.

use std::path::PathBuf;
use std::sync::Arc;

use runner_core::protocol::credentials::TurnCredential;
use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::machine_login::MachineLogin;
use runner_core::protocol::turns::Agent;
use runner_core::{AgentDriver, AgentError, AgentSession, AgentStart, Settings, async_trait};

use crate::agent_processes::AgentProcesses;
use crate::machine_login::Status;
use crate::program::{Program, Versions};
use crate::storage::Storage;
use crate::{claude, codex};

/// The Claude pin supports every login kind. With machine login on, the driver
/// also offers other versions at or above the pin for machine turns only.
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
    machine_login: Option<Status>,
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
        let claude_versions = if settings.agents.machine_login {
            Versions::PinOrLater
        } else {
            Versions::Pin
        };
        let (claude, codex) = tokio::join!(
            Program::probe(
                Agent::Claude,
                settings.agents.claude.path.as_ref(),
                CLAUDE_VERSION,
                claude_versions,
            ),
            Program::probe(
                Agent::Codex,
                settings.agents.codex.path.as_ref(),
                CODEX_VERSION,
                Versions::Pin,
            ),
        );
        let enabled = claude.is_some() || codex.is_some();
        let storage = Storage::open(&settings.runner.state_file, enabled)
            .await?
            .map(Arc::new);
        let machine_login = if settings.agents.machine_login
            && let Some(program) = &claude
        {
            Some(Status::discover(program, &directory, settings.agents.env_file.clone()).await)
        } else {
            None
        };
        Ok(Self {
            claude,
            codex,
            directory,
            storage,
            processes: AgentProcesses::default(),
            machine_login,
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
            .map(|program| {
                let mut offer = program.offer().clone();
                offer.machine_login = self.machine_login.as_ref().map(Status::current);
                offer
            })
            .chain(self.codex.iter().map(|program| program.offer().clone()))
            .collect()
    }

    async fn check_machine_login(&self, agent: Agent) -> Option<MachineLogin> {
        if agent != Agent::Claude {
            return None;
        }
        let program = self.claude.as_ref()?;
        let status = self.machine_login.as_ref()?;
        Some(status.refresh(program, &self.directory).await)
    }

    async fn start(&self, request: AgentStart) -> Result<Box<dyn AgentSession>, AgentError> {
        if request.choice.agent == Agent::Claude
            && matches!(request.credential, TurnCredential::Machine)
            && self.machine_login.is_none()
        {
            return Err(AgentError::Unavailable);
        }
        if self.processes.is_stopped() {
            return Err(AgentError::Failed);
        }
        let storage = self.storage.clone().ok_or(AgentError::Unavailable)?;
        let program = match request.choice.agent {
            Agent::Claude => self.claude.as_ref(),
            Agent::Codex => self.codex.as_ref(),
        }
        .ok_or(AgentError::Unavailable)?;
        if let TurnCredential::Gateway(gateway) = &request.credential
            && !program.offer().login_kinds.contains(&gateway.login_kind)
        {
            return Err(AgentError::Unavailable);
        }
        match request.choice.agent {
            Agent::Claude => {
                claude::start(program, &self.directory, storage, &self.processes, request).await
            }
            Agent::Codex => {
                codex::start(program, &self.directory, storage, &self.processes, request).await
            }
        }
    }
}
