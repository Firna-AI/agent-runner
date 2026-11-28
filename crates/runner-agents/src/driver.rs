//! Composition of the supported agent programs.

use std::path::PathBuf;
use std::sync::Arc;

use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::turns::Agent;
use runner_core::{AgentDriver, AgentError, AgentSession, AgentStart, Settings, async_trait};

use crate::program::Program;
use crate::prompt::Prompts;
use crate::storage::Storage;
use crate::{claude, codex};

/// The process driver for the configured agent programs.
pub struct Driver {
    claude: Option<Program>,
    codex: Option<Program>,
    directory: PathBuf,
    storage: Option<Arc<Storage>>,
    prompts: Prompts,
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
        let attachment_dir = match &settings.files.attachments_dir {
            Some(path) if path.is_absolute() => Some(path.clone()),
            Some(path) => Some(directory.join(path)),
            None if settings.files.context_folder => Some(directory.join(".context/attachments")),
            None => None,
        };
        let (claude, codex) = tokio::join!(
            Program::probe(
                Agent::Claude,
                settings.agents.claude.path.as_ref(),
                claude::VERSION
            ),
            Program::probe(
                Agent::Codex,
                settings.agents.codex.path.as_ref(),
                codex::VERSION
            ),
        );
        let storage = if claude.is_some() || codex.is_some() {
            Some(Arc::new(Storage::open(&settings.runner.state_file).await?))
        } else {
            None
        };
        Ok(Self {
            claude,
            codex,
            directory,
            storage,
            prompts: Prompts {
                directory: attachment_dir,
            },
        })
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
        let storage = self.storage.clone().ok_or(AgentError::Unavailable)?;
        match request.choice.agent {
            Agent::Claude => {
                let program = self.claude.as_ref().ok_or(AgentError::Unavailable)?;
                claude::start(
                    program,
                    &self.directory,
                    storage,
                    self.prompts.clone(),
                    request,
                )
                .await
            }
            Agent::Codex => {
                let program = self.codex.as_ref().ok_or(AgentError::Unavailable)?;
                codex::start(
                    program,
                    &self.directory,
                    storage,
                    self.prompts.clone(),
                    request,
                )
                .await
            }
        }
    }
}
