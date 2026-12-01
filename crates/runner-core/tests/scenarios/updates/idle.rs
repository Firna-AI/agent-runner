//! Idle replacement with controlled turns, report work, and time.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use runner_core::protocol::commands::{BuiltinCommand, CommandIdentity};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::handshake::PROTOCOL_VERSION;
use runner_core::protocol::ids::CommandId;
use runner_core::{
    AgentEvent, CheckOutcome, Disk, DiskError, Error, MemoryDisk, Services, UpdateError, Updater,
    async_trait,
};
use runner_receiver::MemoryStore;
use tokio::sync::{Semaphore, mpsc};

use crate::support::{ScriptedDriver, begin_stdio, bounded, event, ready, send, turn};

use super::{ObservedUpdater, timer, with_clock};

use crate::support::Call;

#[tokio::test]
async fn idle_swap_drains_then_reconnects_once_after_unchanged_apply() {
    let (clock, mut timers) = mpsc::unbounded_channel();
    let (calls, mut observed) = mpsc::unbounded_channel();
    let updater = Arc::new(ObservedUpdater {
        trial: false,
        calls,
        finished_check: Semaphore::new(0),
        checks: AtomicUsize::new(0),
    });
    let (driver, mut starts) = ScriptedDriver::new();
    let host = with_clock(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            updater: updater.clone(),
            ..Services::default()
        },
        clock,
        |_| {},
    );
    let store = Arc::new(MemoryStore::default());
    let mut backend = host.backend(store.clone()).await;
    ready(&mut backend).await;
    assert_eq!(bounded(observed.recv()).await, Some(super::Call::Check));
    assert_eq!(
        bounded(observed.recv()).await,
        Some(super::Call::Welcome(vec![PROTOCOL_VERSION]))
    );
    let mut idle = timer(&mut timers, 120).await;
    let process = backend.hello().process_start_id.clone();

    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "active"))),
    )
    .await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    bounded(idle.closed()).await;
    send(
        &backend,
        BuiltinCommand::UpdateCheck(CommandIdentity {
            command_id: CommandId::new("held-update").unwrap(),
        }),
    )
    .await;
    assert_eq!(bounded(observed.recv()).await, Some(super::Call::Check));
    send(
        &backend,
        BuiltinCommand::StatsRead(CommandIdentity {
            command_id: CommandId::new("stats-during-update").unwrap(),
        }),
    )
    .await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    agent.event(AgentEvent::Idle);
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnCompleted(_)
    ));
    assert!(
        std::iter::from_fn(|| timers.try_recv().ok())
            .all(|timer| timer.seconds != 120 || timer.fire.is_closed()),
        "reported idle time with an update command still running"
    );
    updater.finished_check.add_permits(1);
    timer(&mut timers, 120).await.send(()).unwrap();
    assert_eq!(bounded(observed.recv()).await, Some(super::Call::Swap));
    assert!(bounded(backend.next()).await.is_none());

    let mut reconnected = host.backend(store).await;
    assert_eq!(reconnected.hello().process_start_id, process);
    assert!(
        matches!(event(&mut reconnected).await, BuiltinEvent::RunnerWarning(warning) if warning.diagnostic.code.as_str() == "update_failed")
    );
    ready(&mut reconnected).await;
    assert!(
        std::iter::from_fn(|| timers.try_recv().ok())
            .all(|timer| timer.seconds != 120 || timer.fire.is_closed()),
        "a failed idle swap armed another idle timer"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn inherited_stdio_keeps_staged_releases_for_the_next_start() {
    let (clock, mut timers) = mpsc::unbounded_channel();
    let (calls, _observed) = mpsc::unbounded_channel();
    let host = with_clock(
        Arc::new(MemoryDisk::default()),
        Services {
            updater: Arc::new(ObservedUpdater {
                trial: false,
                calls,
                finished_check: Semaphore::new(0),
                checks: AtomicUsize::new(0),
            }),
            ..Services::default()
        },
        clock,
        |_| {},
    );
    let (_reader, _writer) = begin_stdio(&host).await;
    assert!(
        std::iter::from_fn(|| timers.try_recv().ok())
            .all(|timer| timer.seconds != 120 || timer.fire.is_closed())
    );
    host.shutdown().await;
}

struct FailOneSave {
    disk: MemoryDisk,
    fail: AtomicBool,
}

#[async_trait]
impl Disk for FailOneSave {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        if self.fail.swap(false, Ordering::Relaxed) {
            return Err(DiskError::Write);
        }
        self.disk.save(bytes).await
    }
}

struct PeriodicFailure(AtomicBool);

#[async_trait]
impl Updater for PeriodicFailure {
    fn available(&self) -> bool {
        true
    }

    async fn check(&self) -> Result<CheckOutcome, UpdateError> {
        if self.0.swap(true, Ordering::Relaxed) {
            Err(UpdateError::Failed)
        } else {
            Ok(CheckOutcome::Complete)
        }
    }
}

#[tokio::test]
async fn fatal_periodic_warning_failure_stops_the_active_agent() {
    let (clock, mut timers) = mpsc::unbounded_channel();
    let (driver, mut starts) = ScriptedDriver::new();
    let disk = Arc::new(FailOneSave {
        disk: MemoryDisk::default(),
        fail: AtomicBool::new(false),
    });
    let host = with_clock(
        disk.clone(),
        Services {
            driver,
            updater: Arc::new(PeriodicFailure(AtomicBool::new(false))),
            ..Services::default()
        },
        clock,
        |_| {},
    );
    let periodic = timer(&mut timers, 600).await;
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "fatal-update"))),
    )
    .await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    disk.fail.store(true, Ordering::Relaxed);
    periodic.send(()).unwrap();
    assert!(matches!(
        bounded(agent.next_call()).await,
        Some(Call::Close)
    ));
    assert!(matches!(
        host.result().await,
        Err(Error::Disk(DiskError::Write))
    ));
}

#[tokio::test]
async fn periodic_stats_do_not_extend_the_idle_update_interval() {
    let (clock, mut timers) = mpsc::unbounded_channel();
    let (calls, mut observed) = mpsc::unbounded_channel();
    let host = with_clock(
        Arc::new(MemoryDisk::default()),
        Services {
            updater: Arc::new(ObservedUpdater {
                trial: false,
                calls,
                finished_check: Semaphore::new(0),
                checks: AtomicUsize::new(0),
            }),
            ..Services::default()
        },
        clock,
        |settings| settings.stats.interval_seconds = 30,
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    assert_eq!(bounded(observed.recv()).await, Some(super::Call::Check));
    assert_eq!(
        bounded(observed.recv()).await,
        Some(super::Call::Welcome(vec![PROTOCOL_VERSION]))
    );
    let (mut stats, mut idle) = (None, None);
    while stats.is_none() || idle.is_none() {
        let request = bounded(timers.recv()).await.unwrap();
        if request.fire.is_closed() {
            continue;
        }
        match request.seconds {
            30 => stats = Some(request.fire),
            120 => idle = Some(request.fire),
            _ => {}
        }
    }
    stats.unwrap().send(()).unwrap();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    idle.unwrap()
        .send(())
        .expect("the periodic sample preserves the idle timer");
    assert_eq!(bounded(observed.recv()).await, Some(super::Call::Swap));
    assert!(bounded(backend.next()).await.is_none());
    host.shutdown().await;
}
