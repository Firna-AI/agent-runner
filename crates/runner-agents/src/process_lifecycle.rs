//! Order the last group signal, leader reap, and private file cleanup.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::Duration;

use rustix::process::{Signal, WaitOptions};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

use crate::agent_processes::Registry;
use crate::process_platform::{LeaderState, Platform};

const GRACE_PERIOD: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
/// Report a reap of the leader by code outside the runner before its last group signal.
fn warn_foreign_reap() {
    tracing::warn!(
        "an agent process was reaped outside the runner, so its process group gets no further signal"
    );
}

/// Start the reaper if the process owner drops before cleanup completes.
pub(crate) struct ProcessGuard {
    group: Arc<ProcessGroup>,
}

/// Keep group signals and cleanup ownership in one state for all stop paths.
pub(crate) struct ProcessGroup {
    state: Mutex<State>,
    registry: Weak<Mutex<Registry>>,
    finished: watch::Sender<bool>,
}

struct State {
    signals_open: bool,
    reaper_started: bool,
    platform: Option<Box<dyn Platform>>,
}

impl ProcessGuard {
    /// Take ownership of graceful close and drop cleanup for a registered group.
    pub(crate) fn new(group: Arc<ProcessGroup>) -> Self {
        Self { group }
    }

    /// Give the group time to exit, then complete cleanup after the final signal.
    pub(crate) async fn close(&self) {
        self.group.close().await;
    }
}

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        self.group.kill();
        self.group.start_reaper();
    }
}

impl ProcessGroup {
    /// Track a group whose leader belongs to the runner and is still unreaped.
    pub(crate) fn new(platform: Box<dyn Platform>, registry: Weak<Mutex<Registry>>) -> Self {
        let (finished, _) = watch::channel(false);
        Self {
            state: Mutex::new(State {
                signals_open: true,
                reaper_started: false,
                platform: Some(platform),
            }),
            registry,
            finished,
        }
    }

    /// Signal all registered groups and start their reapers before returning any waits.
    /// Release the registry lock before a reaper can run cleanup in place.
    pub(crate) fn stop_registered(registry: &Mutex<Registry>) -> impl Future<Output = ()> + use<> {
        let active = {
            let mut registry = registry.lock().unwrap_or_else(PoisonError::into_inner);
            registry.mark_stopped();
            registry.snapshot()
        };
        for group in &active {
            group.kill();
        }
        for group in &active {
            group.start_reaper();
        }
        async move {
            for group in active {
                group.wait_finished().await;
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn close(self: &Arc<Self>) {
        self.signal(Signal::TERM);
        let _ = timeout(GRACE_PERIOD, async {
            while !self.grace_complete() {
                sleep(POLL_INTERVAL).await;
            }
        })
        .await;
        self.kill();
        self.reap_async().await;
    }

    fn signal(&self, signal: Signal) {
        let mut state = self.lock();
        if !state.signals_open {
            return;
        }
        let Some(platform) = &state.platform else {
            return;
        };
        if platform.leader() == LeaderState::Reaped {
            warn_foreign_reap();
            state.signals_open = false;
            return;
        }
        platform.signal(signal);
        if signal == Signal::KILL {
            state.signals_open = false;
        }
    }

    fn grace_complete(&self) -> bool {
        let mut state = self.lock();
        if !state.signals_open {
            return true;
        }
        let Some(platform) = &state.platform else {
            return true;
        };
        match platform.leader() {
            LeaderState::Running => false,
            LeaderState::Exited => !platform.has_live_members(),
            LeaderState::Reaped => {
                warn_foreign_reap();
                state.signals_open = false;
                true
            }
        }
    }

    /// Send the final group signal once, before any path can reap the leader.
    fn kill(&self) {
        self.signal(Signal::KILL);
    }

    /// Reap outside Tokio so cleanup can finish during runtime shutdown.
    fn start_reaper(self: &Arc<Self>) {
        {
            let mut state = self.lock();
            if state.reaper_started || state.platform.is_none() {
                return;
            }
            state.reaper_started = true;
        }
        let group = self.clone();
        if let Err(error) = thread::Builder::new()
            .name("agent-process-reaper".into())
            .spawn(move || group.reap_blocking())
        {
            tracing::warn!(%error, "could not start the agent process reaper");
            self.reap_blocking();
        }
    }

    fn reap_blocking(self: &Arc<Self>) {
        let platform = self.lock().platform.take();
        if let Some(platform) = platform {
            while !platform.reap(WaitOptions::empty()) {
                thread::sleep(POLL_INTERVAL);
            }
            self.finish(platform);
        }
    }

    async fn reap_async(self: &Arc<Self>) {
        let platform = loop {
            {
                let mut state = self.lock();
                let Some(platform) = state.platform.as_ref().filter(|_| !state.reaper_started)
                else {
                    break None;
                };
                if platform.reap(WaitOptions::NOHANG) {
                    break state.platform.take();
                }
            }
            sleep(POLL_INTERVAL).await;
        };
        if let Some(platform) = platform {
            self.finish(platform);
        } else {
            self.wait_finished().await;
        }
    }

    fn finish(self: &Arc<Self>, platform: Box<dyn Platform>) {
        {
            let mut platform = platform;
            platform.remove_files();
        }
        if let Some(registry) = self.registry.upgrade() {
            registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(self);
        }
        self.finished.send_replace(true);
    }

    /// Wait for private file cleanup and the release of the registration.
    async fn wait_finished(&self) {
        let _ = self
            .finished
            .subscribe()
            .wait_for(|finished| *finished)
            .await;
    }
}

#[cfg(test)]
#[path = "_tests_/process_lifecycle_tests.rs"]
mod process_lifecycle_tests;

#[cfg(test)]
#[path = "_tests_/tracing_capture.rs"]
mod tracing_capture;
