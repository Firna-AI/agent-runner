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
    /// Returns after each of those agent processes has exited, been reaped, and had
    /// its private folder removed. Each call kills and waits for the agent processes
    /// that are registered when it runs. Once sent, the kills and cleanup continue
    /// if the call is dropped.
    pub async fn force_stop(&self) {
        let active = self.lock().active.clone();
        for process in &active {
            process.kill();
        }
        for process in &active {
            process.start_reaper();
        }
        for process in active {
            process.wait_finished().await;
        }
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
