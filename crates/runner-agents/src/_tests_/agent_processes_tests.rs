//! Verify the shared handle rejects starts after a force stop.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_core::AgentError;

use crate::process_platform::Platform;

use super::AgentProcesses;

#[tokio::test]
async fn register_rejects_after_force_stop_without_spawning() {
    let processes = AgentProcesses::default();
    processes.force_stop().await;
    let spawned = Arc::new(AtomicBool::new(false));
    let observed = spawned.clone();

    let result = processes.register(|| -> Result<((), Box<dyn Platform>), AgentError> {
        observed.store(true, Ordering::Relaxed);
        Err(AgentError::Failed)
    });

    assert_eq!(result.err(), Some(AgentError::Failed));
    assert!(!spawned.load(Ordering::Relaxed));
}
