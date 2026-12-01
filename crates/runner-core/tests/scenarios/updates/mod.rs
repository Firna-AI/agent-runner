//! Update commands and trial starts at the runner connection boundary.

mod file_work;
mod idle;
mod reconnect;

use std::convert::Infallible;
use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use std::time::Duration;

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::{BuiltinCommand, CommandIdentity};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::handshake::{Capability, KnownCapability, ProtocolVersion};
use runner_core::protocol::ids::CommandId;
use runner_core::protocol::wire::Timestamp;
use runner_core::{
    CheckOutcome, Clock, Disk, Error, MemoryDisk, Services, Settings, SwapError, UpdateError,
    Updater, async_trait,
};
use runner_receiver::MemoryStore;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Semaphore, mpsc, oneshot};

use crate::support::{Host, bounded, event, read, ready, send};

struct FailingUpdater(AtomicBool);

#[async_trait]
impl Updater for FailingUpdater {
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
async fn update_check_reports_failure_with_its_command_id() {
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            updater: Arc::new(FailingUpdater(AtomicBool::new(false))),
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let id = CommandId::new("check-release").unwrap();
    send(
        &backend,
        BuiltinCommand::UpdateCheck(CommandIdentity {
            command_id: id.clone(),
        }),
    )
    .await;
    let warning = event(&mut backend).await;
    assert!(
        matches!(
            &warning,
            BuiltinEvent::RunnerWarning(warning) if warning.diagnostic.code.as_str() == "update_failed"
                && warning.command_id.as_ref() == Some(&id)
        ),
        "{warning:?}"
    );
    host.shutdown().await;
}

struct ManualClock(mpsc::UnboundedSender<Timer>);

struct Timer {
    seconds: u64,
    fire: oneshot::Sender<()>,
    observed: oneshot::Receiver<()>,
}

#[async_trait]
impl Clock for ManualClock {
    fn now(&self) -> Result<Timestamp, Error> {
        Ok(Timestamp::from_millis(123)?)
    }

    async fn sleep(&self, duration: Duration) {
        let (fire, elapsed) = oneshot::channel();
        let (tell_test, observed) = oneshot::channel();
        let _ = self.0.send(Timer {
            seconds: duration.as_secs(),
            fire,
            observed,
        });
        if elapsed.await.is_err() {
            pending::<()>().await;
        }
        let _ = tell_test.send(());
    }
}

fn with_clock(
    disk: Arc<dyn Disk>,
    services: Services,
    clock: mpsc::UnboundedSender<Timer>,
    configure: impl FnOnce(&mut Settings),
) -> Host {
    Host::configure_services(disk, services, |settings, services| {
        services.clock = Arc::new(ManualClock(clock));
        configure(settings);
    })
}

async fn timer(timers: &mut mpsc::UnboundedReceiver<Timer>, seconds: u64) -> oneshot::Sender<()> {
    take_timer(timers, seconds).await.fire
}

async fn take_timer(timers: &mut mpsc::UnboundedReceiver<Timer>, seconds: u64) -> Timer {
    loop {
        let timer = bounded(timers.recv()).await.unwrap();
        if timer.seconds == seconds && !timer.fire.is_closed() {
            return timer;
        }
    }
}

struct ObservedUpdater {
    trial: bool,
    calls: mpsc::UnboundedSender<Call>,
    finished_check: Semaphore,
    checks: AtomicUsize,
}

#[derive(Debug, Eq, PartialEq)]
enum Call {
    Check,
    Welcome(Vec<ProtocolVersion>),
    Swap,
}

#[async_trait]
impl Updater for ObservedUpdater {
    fn available(&self) -> bool {
        true
    }

    async fn check(&self) -> Result<CheckOutcome, UpdateError> {
        self.calls.send(Call::Check).unwrap();
        if self.checks.fetch_add(1, Ordering::Relaxed) > 0 {
            self.finished_check.acquire().await.unwrap().forget();
        }
        Ok(CheckOutcome::Complete)
    }

    async fn pending_confirmation(&self) -> Result<bool, UpdateError> {
        Ok(self.trial)
    }

    async fn welcome(&self, accepted: &[ProtocolVersion]) -> Result<(), UpdateError> {
        self.calls.send(Call::Welcome(accepted.to_vec())).unwrap();
        Ok(())
    }

    async fn staged(&self) -> Result<bool, UpdateError> {
        Ok(true)
    }

    async fn swap(&self) -> Result<Infallible, SwapError> {
        self.calls.send(Call::Swap).unwrap();
        Err(SwapError::Unchanged)
    }
}

#[tokio::test]
async fn trial_exits_after_its_configured_deadline_without_welcome() {
    let (clock, mut timers) = mpsc::unbounded_channel();
    let (calls, mut observed) = mpsc::unbounded_channel();
    let host = with_clock(
        Arc::new(MemoryDisk::default()),
        Services {
            updater: Arc::new(ObservedUpdater {
                trial: true,
                calls,
                finished_check: Semaphore::new(0),
                checks: AtomicUsize::new(0),
            }),
            ..Services::default()
        },
        clock,
        |settings| settings.update.confirm_seconds = 37,
    );
    let pipe = host.pipe();
    assert!(matches!(read(&*pipe).await, Some(Message::Hello(_))));
    assert_eq!(bounded(observed.recv()).await, Some(Call::Check));
    let deadline = timer(&mut timers, 37).await;
    timer(&mut timers, 600).await.send(()).unwrap();
    assert_eq!(bounded(observed.recv()).await, Some(Call::Check));
    deadline.send(()).unwrap();
    assert!(matches!(
        host.result().await,
        Err(Error::UpdateConfirmation)
    ));
}

#[tokio::test]
async fn disabled_updates_offer_no_capability_and_do_no_update_work() {
    let (calls, mut observed) = mpsc::unbounded_channel();
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            updater: Arc::new(ObservedUpdater {
                trial: true,
                calls,
                finished_check: Semaphore::new(0),
                checks: AtomicUsize::new(0),
            }),
            ..Services::default()
        },
        |settings| settings.update.enabled = false,
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    assert!(
        !backend
            .hello()
            .capabilities
            .contains(&Capability::Known(KnownCapability::Update))
    );
    assert_eq!(observed.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    host.shutdown().await;
}

#[tokio::test]
async fn a_trial_that_exits_before_welcome_reports_a_failed_start() {
    let (calls, _observed) = mpsc::unbounded_channel();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            updater: Arc::new(ObservedUpdater {
                trial: true,
                calls,
                finished_check: Semaphore::new(0),
                checks: AtomicUsize::new(0),
            }),
            ..Services::default()
        },
    );
    let (reader, mut writer) = host.stdio_pipe();
    assert!(matches!(read(&*reader).await, Some(Message::Hello(_))));
    writer.shutdown().await.unwrap();
    assert!(matches!(host.result().await, Err(Error::UpdateStartup)));
}
