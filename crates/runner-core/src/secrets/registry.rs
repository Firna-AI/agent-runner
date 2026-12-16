//! Authenticate a socket request and bind its work to one agent process.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use runner_protocol::backend_tools::{BackendTool, ToolResult};
use runner_protocol::credentials::GatewayCredential;
use runner_protocol::ids::{CallId, RequestId, SecretName};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turn_events::TurnContext;
use tokio::sync::{RwLock, watch};
use uuid::Uuid;

use crate::error::Error;
use crate::filter::OutputFilter;

use super::config::{AgentEnvironment, HelperCommands, RunnerMcp};
use super::pending::Pending;
#[cfg(target_os = "linux")]
use super::process::{CommandRunner, Shell};
use super::wire::ToolError;

pub(super) enum Decision {
    Grant(BTreeMap<SecretName, SensitiveString>),
    Deny(Option<String>),
}

pub(crate) struct Tools {
    helpers: HelperCommands,
    socket: PathBuf,
    sessions: Arc<Sessions>,
    pub(super) approvals: Pending<RequestId, Decision>,
    pub(super) calls: Pending<CallId, ToolResult>,
    #[cfg(target_os = "linux")]
    pub(super) process: Box<dyn CommandRunner>,
}

#[derive(Default)]
struct Sessions(Mutex<BTreeMap<Uuid, Arc<Session>>>);

pub(crate) struct ProcessTools {
    sessions: Arc<Sessions>,
    key: Uuid,
    phase: watch::Sender<Phase>,
    session: Arc<Session>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Running,
    Closed,
}

pub(super) struct Session {
    pub(super) turn: TurnContext,
    pub(super) git_turn_credential: Option<GatewayCredential>,
    pub(super) tools: Arc<[BackendTool]>,
    pub(super) environment: Arc<OnceLock<AgentEnvironment>>,
    pub(super) work: RwLock<()>,
    phase: watch::Receiver<Phase>,
    stop: watch::Receiver<bool>,
}

impl Tools {
    pub(crate) fn new(helpers: HelperCommands, socket: PathBuf) -> Self {
        Self {
            helpers,
            socket,
            sessions: Arc::default(),
            approvals: Pending::default(),
            calls: Pending::default(),
            #[cfg(target_os = "linux")]
            process: Box::new(Shell),
        }
    }

    pub(crate) fn config(&self) -> RunnerMcp {
        RunnerMcp::with_helpers(self.helpers.clone(), self.socket.clone())
    }

    pub(crate) fn activate(
        &self,
        config: &RunnerMcp,
        turn: TurnContext,
        tools: Arc<[BackendTool]>,
        git_turn_credential: Option<GatewayCredential>,
        stop: watch::Receiver<bool>,
        filter: &OutputFilter,
    ) -> Result<ProcessTools, Error> {
        filter.register_token(&config.key())?;
        let (phase, signal) = watch::channel(Phase::Starting);
        let session = Arc::new(Session {
            turn,
            git_turn_credential,
            tools,
            environment: config.environment.clone(),
            work: RwLock::default(),
            phase: signal,
            stop,
        });
        let mut sessions = self.sessions.0.lock().or(Err(Error::Task))?;
        match sessions.entry(config.key) {
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(session.clone()),
            std::collections::btree_map::Entry::Occupied(_) => return Err(Error::Task),
        };
        Ok(ProcessTools {
            sessions: self.sessions.clone(),
            key: config.key,
            phase,
            session,
        })
    }

    pub(super) fn authenticate(&self, key: &SensitiveString) -> Result<Arc<Session>, ToolError> {
        let key = Uuid::parse_str(key.expose()).or(Err(ToolError::Unauthorized))?;
        self.sessions
            .0
            .lock()
            .or(Err(ToolError::Unavailable))?
            .get(&key)
            .filter(|session| !session.is_ended())
            .cloned()
            .ok_or(ToolError::Unauthorized)
    }
}

impl ProcessTools {
    pub(crate) fn ready(&self) {
        self.phase.send_replace(Phase::Running);
    }

    pub(crate) async fn close(self) {
        self.phase.send_replace(Phase::Closed);
        let _closed = self.session.work.write().await;
    }
}

impl Drop for ProcessTools {
    fn drop(&mut self) {
        self.phase.send_replace(Phase::Closed);
        if let Ok(mut sessions) = self.sessions.0.lock() {
            sessions.remove(&self.key);
        }
    }
}

impl Session {
    pub(super) fn is_ended(&self) -> bool {
        *self.stop.borrow() || *self.phase.borrow() == Phase::Closed
    }

    pub(super) fn start_command<T>(
        &self,
        start: impl FnOnce() -> Result<T, ToolError>,
    ) -> Result<T, ToolError> {
        let stop = self.stop.borrow();
        let phase = self.phase.borrow();
        if *stop || *phase != Phase::Running {
            return Err(ToolError::TurnEnded);
        }
        start()
    }

    pub(super) async fn ended(&self) {
        let mut stop = self.stop.clone();
        let mut phase = self.phase.clone();
        tokio::select! {
            _ = stop.wait_for(|stopped| *stopped) => {},
            _ = phase.wait_for(|phase| *phase == Phase::Closed) => {},
        }
    }

    pub(super) async fn running(&self) -> bool {
        let mut phase = self.phase.clone();
        tokio::select! {
            biased;
            _ = self.ended() => false,
            result = phase.wait_for(|phase| *phase == Phase::Running) => result.is_ok(),
        }
    }
}
