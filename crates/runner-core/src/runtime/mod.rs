//! Composition and graceful shutdown for one runner process.

mod admission;
mod child;
mod commands;
mod connection_reply;
mod driver;
mod end;
mod engine;
mod file_commands;
mod file_input;
mod file_queue;
mod file_reports;
mod file_updates;
mod intake;
mod login_check;
mod output;
mod prepare;
mod priority;
mod reports;
mod revocation;
pub(crate) mod stats;
mod steering;
mod turn;
mod update;
mod update_jobs;

#[cfg(test)]
#[path = "_tests_/prepare_tests.rs"]
mod prepare_tests;

use std::collections::BTreeSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use runner_protocol::events::{BuiltinEvent, Event, RunnerWarning};
use runner_protocol::handshake::{Capability, Hello, KnownCapability, PROTOCOL_VERSION, Release};
use runner_protocol::ids::{CommandId, DiagnosticCode, ProcessStartId, StreamId};
use runner_protocol::turn_events::{Diagnostic, TurnContext};
use runner_protocol::wire::True;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::disk::Disk;
use crate::error::Error;
use crate::link::Link;
use crate::secrets::{HelperCommands, RunnerMcp, ToolSocket, Tools};
use crate::services::{Connector, Services};
use crate::settings::Settings;
use crate::state::{Change, Journal};

use self::engine::Engine;
use self::priority::Commands;
use self::revocation::TurnCredentials;
use self::update::{UpdateRun, shutdown_for_updates};

/// A host's signal to stop active turns and flush their durable ends.
pub type Shutdown = Pin<Box<dyn Future<Output = ()> + Send>>;

/// One configured runner process.
#[async_trait]
pub trait Runner: Send {
    /// Recover saved turns, connect out, and run until shutdown or terminal failure.
    async fn run(self: Box<Self>, shutdown: Shutdown) -> Result<(), Error>;
}

/// The runner implementation used by the CLI and embedders.
pub struct Runtime {
    settings: Arc<Settings>,
    release: Release,
    disk: Arc<dyn Disk>,
    connector: Arc<dyn Connector>,
    services: Services,
    helpers: HelperCommands,
}

impl Runtime {
    /// Compose a runner with its storage, transport connector, and services.
    pub fn new(
        settings: Settings,
        release: Release,
        disk: Arc<dyn Disk>,
        connector: Arc<dyn Connector>,
        services: Services,
    ) -> Result<Self, Error> {
        settings.validate()?;
        let mut names = BTreeSet::new();
        if services
            .extensions
            .iter()
            .any(|extension| !names.insert(extension.name()))
        {
            return Err(Error::Settings("extensions"));
        }
        Ok(Self {
            services: driver::with_machine_login(services, settings.agents.machine_login),
            settings: Arc::new(settings),
            release,
            disk,
            connector,
            helpers: HelperCommands::new(PathBuf::from(RunnerMcp::NAME)),
        })
    }

    /// Set the executable for both helpers and keep their arguments.
    pub fn with_mcp_program(mut self, program: PathBuf) -> Self {
        self.helpers.set_program(program);
        self
    }

    /// Set the executable and arguments for the runner's helpers.
    pub fn with_helpers(mut self, helpers: HelperCommands) -> Self {
        self.helpers = helpers;
        self
    }
}

pub(crate) struct Shared {
    pub(crate) settings: Arc<Settings>,
    pub(crate) services: Services,
    pub(crate) journal: Journal,
    pub(crate) commands: Commands,
    pub(crate) tools: Tools,
    turn_credentials: TurnCredentials,
    update: UpdateRun,
}

#[async_trait]
impl Runner for Runtime {
    async fn run(self: Box<Self>, shutdown: Shutdown) -> Result<(), Error> {
        let Runtime {
            settings,
            release,
            disk,
            connector,
            services,
            helpers,
        } = *self;
        let journal = Journal::open(disk, StreamId::new(Uuid::new_v4().to_string())?).await?;
        let socket = ToolSocket::bind()?;
        let update = UpdateRun::start(&settings, &*services.updater).await?;
        let shared = Arc::new(Shared {
            settings,
            services,
            journal,
            commands: Commands::default(),
            tools: Tools::new(helpers, socket.path().to_owned()),
            turn_credentials: TurnCredentials::default(),
            update,
        });
        let hello = shared.hello(release).await?;
        let (stop_updates, mut shutdown) = shutdown_for_updates(shutdown);
        let run = async {
            loop {
                let result = {
                    let (inbox, commands) = mpsc::unbounded_channel();
                    let (stop_engine, stopped) = watch::channel(false);
                    let (drain_link, drain) = watch::channel(false);
                    let link = Link {
                        shared: shared.clone(),
                        connector: connector.clone(),
                        hello: hello.clone(),
                        command_budget: Default::default(),
                        engine: inbox,
                        stop_engine: stop_engine.clone(),
                    }
                    .run(drain);
                    let engine = Engine::new(shared.clone()).run(commands, &mut shutdown, stopped);
                    socket.while_running(shared.clone(), stop_engine.clone(), async {
                        tokio::pin!(link, engine);
                        tokio::select! {
                            result = &mut link => {
                                stop_engine.send_replace(true);
                                let engine_result = engine.await;
                                result.and(engine_result)
                            }
                            result = &mut engine => {
                                drain_link.send_replace(true);
                                tokio::select! {
                                    link_result = &mut link => result.and(link_result),
                                    _ = shared.services.clock.sleep(Duration::from_secs(1)) => result,
                                }
                            }
                        }
                    }).await
                };
                result?;
                if !shared.swap_after_drain(&mut shutdown).await? {
                    return Ok(());
                }
            }
        };
        shared.run_with_updates(run, stop_updates).await
    }
}

impl Shared {
    async fn hello(&self, mut release: Release) -> Result<Hello, Error> {
        release.features.sort();
        release.features.dedup();
        let mut capabilities = Vec::new();
        for capability in self.services.files.capabilities() {
            let enabled = match capability {
                KnownCapability::Ports => cfg!(target_os = "linux") && self.settings.ports.enabled,
                KnownCapability::Skills => self.settings.skills.enabled,
                KnownCapability::ContextFolder => self.settings.files.context_folder,
                KnownCapability::Attachments => {
                    self.settings.files.context_folder
                        || self.settings.files.attachments_dir.is_some()
                }
                KnownCapability::Update | KnownCapability::MachineLogin => false,
            };
            if enabled && !capabilities.contains(&Capability::Known(capability)) {
                capabilities.push(Capability::Known(capability));
            }
        }
        if self.update.enabled {
            capabilities.push(Capability::Known(KnownCapability::Update));
        }
        if self.settings.agents.machine_login {
            capabilities.push(Capability::Known(KnownCapability::MachineLogin));
        }
        Ok(Hello {
            protocol_version: PROTOCOL_VERSION,
            runner_id: self.settings.runner.id.clone(),
            stream_id: self.journal.stream_id().await,
            process_start_id: ProcessStartId::new(Uuid::new_v4().to_string())?,
            release,
            agents: self.services.driver.offers(),
            roots: self
                .settings
                .roots
                .iter()
                .map(|root| root.id.clone())
                .collect(),
            capabilities,
            command_budget: None,
            notice_budget: None,
            stop_cancel: Some(True::default()),
            extensions: self
                .services
                .extensions
                .iter()
                .map(|extension| extension.name())
                .collect(),
        })
    }

    pub(super) async fn emit(&self, event: BuiltinEvent) -> Result<(), Error> {
        let events = self.services.filter.event(Event::Builtin(event))?;
        if events.is_empty() {
            return Ok(());
        }
        let time = self.services.clock.now()?;
        self.journal
            .edit(move |state| {
                for event in events {
                    state.append(event, time)?;
                }
                Ok(Change::Save(()))
            })
            .await
    }

    pub(crate) async fn warn(
        &self,
        code: &'static str,
        text: &'static str,
        turn: Option<TurnContext>,
        command: Option<CommandId>,
    ) -> Result<(), Error> {
        let (thread_id, turn_id) = turn.map_or((None, None), |turn| {
            (Some(turn.thread_id), Some(turn.turn_id))
        });
        let command_id = command.filter(|id| self.services.filter.identity(id.as_str()).is_ok());
        self.emit(BuiltinEvent::RunnerWarning(RunnerWarning {
            diagnostic: diagnostic(code, text)?,
            thread_id,
            turn_id,
            command_id,
        }))
        .await
    }

    pub(super) fn check_turn(&self, turn: &TurnContext) -> Result<(), Error> {
        self.services.filter.identity(turn.thread_id.as_str())?;
        self.services.filter.identity(turn.turn_id.as_str())
    }
}

fn diagnostic(code: &'static str, message: &'static str) -> Result<Diagnostic, Error> {
    Ok(Diagnostic {
        code: DiagnosticCode::new(code)?,
        message: message.to_owned(),
    })
}
