//! Shared registration and force stop for agent processes.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use runner_core::AgentError;

use crate::process_lifecycle::{ProcessGroup, ProcessGuard};
use crate::process_platform::Platform;

/// A shared handle for the agent processes of one or more drivers.
#[derive(Clone, Default)]
pub struct AgentProcesses(Arc<Mutex<Registry>>);

/// The processes that have yet to finish cleanup.
#[derive(Default)]
pub(crate) struct Registry {
    active: Vec<Arc<ProcessGroup>>,
}

impl AgentProcesses {
    /// Kill the group of each agent process that is registered with this handle.
    ///
    /// Returns after each of those agent processes has exited and been reaped,
    /// and after the runner has tried to remove its private folder. The runner
    /// logs a `tracing` warning if removal fails. Each call kills and waits for
    /// the agent processes that are registered when it runs. Once sent, the
    /// kills and cleanup continue if the call is dropped.
    pub async fn force_stop(&self) {
        ProcessGroup::stop_registered(&self.0).await;
    }

    /// Keep the spawn and registration under the same lock as force stop.
    pub(crate) fn register<T>(
        &self,
        spawn: impl FnOnce() -> Result<(T, Box<dyn Platform>), AgentError>,
    ) -> Result<(T, ProcessGuard), AgentError> {
        let mut registry = self.lock();
        let (value, platform) = spawn()?;
        let group = Arc::new(ProcessGroup::new(platform, Arc::downgrade(&self.0)));
        registry.active.push(group.clone());
        Ok((value, ProcessGuard::new(group)))
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Registry {
    /// Take a snapshot of every active registration.
    pub(crate) fn snapshot(&self) -> Vec<Arc<ProcessGroup>> {
        self.active.clone()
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
