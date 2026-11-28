//! Idle replacement with controlled turns, report work, and time.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use runner_core::protocol::commands::{BuiltinCommand, CommandIdentity};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::handshake::PROTOCOL_VERSION;
use runner_core::protocol::ids::CommandId;
use runner_core::{AgentEvent, MemoryDisk, Services};
use runner_receiver::MemoryStore;
use tokio::sync::{Semaphore, mpsc};

use crate::support::{Host, ScriptedDriver, bounded, event, ready, send, turn};

use super::{Call, ManualClock, ObservedUpdater, timer};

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
    let host = Host::with_clock(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            updater: updater.clone(),
            ..Services::default()
        },
        Some(Arc::new(ManualClock(clock))),
        |_| {},
    );
    let store = Arc::new(MemoryStore::default());
    let mut backend = host.backend(store.clone()).await;
    ready(&mut backend).await;
    assert_eq!(bounded(observed.recv()).await, Some(Call::Check));
    assert_eq!(
        bounded(observed.recv()).await,
        Some(Call::Welcome(vec![PROTOCOL_VERSION]))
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
    assert_eq!(bounded(observed.recv()).await, Some(Call::Check));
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
    assert_eq!(bounded(observed.recv()).await, Some(Call::Swap));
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
