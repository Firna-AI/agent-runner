//! Shared registration and force stop for agent processes.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use runner_core::AgentError;

use crate::process_lifecycle::{ProcessGroup, ProcessGuard};
use crate::process_platform::Platform;

/// A shared handle for the agent processes of one or more drivers.
///
/// A host program that embeds the runner keeps each child of the runner
/// waitable. It does not ignore `SIGCHLD`. It does not set `SA_NOCLDWAIT`. It
/// waits only by process ID for its own children. A wait outside the runner can
/// reap an agent process before its last group signal. The runner then logs a
/// warning and sends that group no further signal. After a force stop, the
/// handle refuses each later agent start. So a new runner after a force stop
/// needs a new handle.
#[derive(Clone, Default)]
pub struct AgentProcesses(Arc<Mutex<Registry>>);

/// The processes that have yet to finish cleanup.
///
/// A mutable registry exists only while the handle lock is held. The `stop`
/// and `admit` methods keep their steps in one lock scope. Each agent start
/// then joins the snapshot of a force stop or is refused.
#[derive(Default)]
pub(crate) struct Registry {
    active: Vec<Arc<ProcessGroup>>,
    stopped: bool,
}

impl AgentProcesses {
    /// Kill the group of each agent process that is registered with this handle.
    ///
    /// Returns after each of those agent processes has exited and been reaped,
    /// and after the runner has tried to remove its private folder. The runner
    /// logs a `tracing` warning if removal fails. Each call kills and waits for
    /// the agent processes that are registered when it runs. Once sent, the
    /// kills and cleanup continue if the call is dropped.
    /// After the call starts, the handle refuses each later agent start with
    /// `AgentError::Failed`, so its turn fails with `agent_failed`, unless Stop
    /// or a shutdown already ended it.
    pub async fn force_stop(&self) {
        ProcessGroup::stop_registered(&self.0).await;
    }

    /// Keep the spawn and registration under the same lock as force stop.
    pub(crate) fn register<T>(
        &self,
        spawn: impl FnOnce() -> Result<(T, Box<dyn Platform>), AgentError>,
    ) -> Result<(T, ProcessGuard), AgentError> {
        let mut registry = self.lock();
        registry.admit(spawn, Arc::downgrade(&self.0))
    }

    /// Report whether a force stop has marked this handle.
    pub(crate) fn is_stopped(&self) -> bool {
        self.lock().stopped
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Registry {
    /// Mark the handle and take a snapshot of every active registration.
    pub(crate) fn stop(&mut self) -> Vec<Arc<ProcessGroup>> {
        self.stopped = true;
        self.active.clone()
    }

    /// Admit a process while the registry lock is held.
    fn admit<T>(
        &mut self,
        spawn: impl FnOnce() -> Result<(T, Box<dyn Platform>), AgentError>,
        weak_registry: Weak<Mutex<Registry>>,
    ) -> Result<(T, ProcessGuard), AgentError> {
        if self.stopped {
            return Err(AgentError::Failed);
        }
        let (value, platform) = spawn()?;
        let group = Arc::new(ProcessGroup::new(platform, weak_registry));
        self.active.push(group.clone());
        Ok((value, ProcessGuard::new(group)))
    }

    /// Release this registration after the reap and removal of the private files.
    pub(crate) fn remove(&mut self, group: &Arc<ProcessGroup>) {
        self.active.retain(|entry| !Arc::ptr_eq(entry, group));
    }
}

impl fmt::Debug for AgentProcesses {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentProcesses")
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[path = "_tests_/agent_processes_tests.rs"]
mod agent_processes_tests;
