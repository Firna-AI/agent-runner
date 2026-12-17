//! Assemble the runner's standard services with a host-provided connector.

use std::sync::Arc;

use runner_agents::{AgentProcesses, Driver};
use runner_core::protocol::handshake::Release;
use runner_core::{
    Connector, Error, FileDisk, HelperCommands, OutputFilter, Runner, Runtime, Services, Settings,
    Shutdown, Updater, async_trait, git_credentials,
};
use runner_files::Files;
use runner_sidecar::{git, revocation};
use runner_stats::SystemStats;

use crate::process::release;
use crate::{git_credential, revoke_turn};

/// A runner with the standard drivers, reports, and sidecar clients.
pub struct Composition {
    settings: Settings,
    connector: Arc<dyn Connector>,
    helpers: HelperCommands,
    release: Release,
    filter: Arc<OutputFilter>,
    updater: Option<Arc<dyn Updater>>,
    agent_processes: AgentProcesses,
}

impl Composition {
    /// Use the host's settings, transport connector, and helper commands.
    pub fn new(settings: Settings, connector: Arc<dyn Connector>, helpers: HelperCommands) -> Self {
        Self {
            settings,
            connector,
            helpers,
            release: release(),
            filter: Arc::default(),
            updater: None,
            agent_processes: AgentProcesses::default(),
        }
    }

    /// Share an output filter with the host or its connector.
    /// The default is a new filter.
    pub fn with_filter(mut self, filter: Arc<OutputFilter>) -> Self {
        self.filter = filter;
        self
    }

    /// Supply an updater. The default runner has no updater.
    pub fn with_updater(mut self, updater: Arc<dyn Updater>) -> Self {
        self.updater = Some(updater);
        self
    }

    /// Set the release offered in `hello`. The default is the runner build's release.
    pub fn with_release(mut self, release: Release) -> Self {
        self.release = release;
        self
    }

    /// Register the runner's agent processes with a host-provided force-stop handle.
    /// The host keeps each child of the runner waitable. It does not ignore
    /// `SIGCHLD` or set `SA_NOCLDWAIT`. It waits only by process ID for its own
    /// children. See [`AgentProcesses`] for the full host rule. A runner after a
    /// force stop needs a new handle.
    pub fn with_agent_processes(mut self, processes: AgentProcesses) -> Self {
        self.agent_processes = processes;
        self
    }
}

#[async_trait]
impl Runner for Composition {
    async fn run(self: Box<Self>, shutdown: Shutdown) -> Result<(), Error> {
        let Self {
            settings,
            connector,
            helpers,
            release,
            filter,
            updater,
            agent_processes,
        } = *self;
        settings.validate()?;
        if !settings.agents.machine_login && Driver::has_login_environment(&settings.agents).await {
            tracing::warn!(
                "[runner-cli] GitHub or provider login variables are set in the runner environment or agents.env_file"
            );
        }
        let git_credentials =
            git::client::Client::new()
                .ok()
                .map(|client| -> Arc<dyn git_credentials::Gateway> {
                    Arc::new(git_credential::Gateway(client))
                });
        let turn_revoker = Arc::new(revoke_turn::Gateway(
            revocation::Client::new().or(Err(Error::Settings("revocation client")))?,
        ));
        let stats = Arc::new(SystemStats::default());
        let disk = FileDisk::open(settings.runner.state_file.clone()).await?;
        let mut services = Services {
            git_credentials,
            turn_revoker: Some(turn_revoker),
            stats,
            files: Arc::new(Files::new(&settings)),
            driver: Arc::new(
                Driver::discover(&settings)
                    .await
                    .or(Err(Error::Settings("agents")))?
                    .with_processes(agent_processes),
            ),
            filter,
            ..Services::default()
        };
        if let Some(updater) = updater {
            services.updater = updater;
        }
        let runtime = Runtime::new(settings, release, Arc::new(disk), connector, services)?
            .with_helpers(helpers);
        Box::new(runtime).run(shutdown).await
    }
}
