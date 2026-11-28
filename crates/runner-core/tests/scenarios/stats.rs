//! Stats reporting over an active connection with a controllable clock.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use runner_core::protocol::codec::Message;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::stats::{CpuStats, MemoryStats, StatsSource, StatsUpdated};
use runner_core::protocol::wire::Timestamp;
use runner_core::{
    Clock, Error, MemoryDisk, RootSettings, ServiceError, Services, StatsReader, StatsSettings,
    async_trait,
};
use runner_receiver::MemoryStore;
use tokio::sync::{mpsc, oneshot};

use crate::support::{Host, bounded, event, read, ready, send, stats};

type Deadline = (Duration, oneshot::Sender<()>);

struct ManualClock(mpsc::UnboundedSender<Deadline>);

#[async_trait]
impl Clock for ManualClock {
    fn now(&self) -> Result<Timestamp, Error> {
        Ok(Timestamp::from_millis(123)?)
    }

    async fn sleep(&self, duration: Duration) {
        let (advance, deadline) = oneshot::channel();
        if self.0.send((duration, advance)).is_ok() {
            let _ = deadline.await;
        }
    }
}

#[tokio::test]
async fn stats_timer_uses_the_default_interval_and_cancels_on_disconnect() {
    let (host, mut deadlines) = host(StatsSettings::default(), |_| {});
    let store = Arc::new(MemoryStore::default());
    let mut backend = host.backend(store).await;
    ready(&mut backend).await;

    let deadline = bounded(deadlines.recv()).await.unwrap();
    assert_eq!(deadline.0, Duration::from_secs(30));
    deadline.1.send(()).unwrap();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));

    let (duration, scheduled) = bounded(deadlines.recv()).await.unwrap();
    assert_eq!(duration, Duration::from_secs(30));
    send(&backend, stats("on-demand")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    drop(backend);

    let (duration, reconnect) = bounded(deadlines.recv()).await.unwrap();
    assert_eq!(duration, Duration::from_secs(1));
    assert_eq!(scheduled.send(()), Err(()));
    reconnect.send(()).unwrap();
    let next = host.pipe();
    assert!(matches!(read(&*next).await, Some(Message::Hello(_))));
    assert!(deadlines.try_recv().is_err());
    host.shutdown().await;
}

#[tokio::test]
async fn zero_interval_keeps_welcome_and_on_demand_stats() {
    let (host, mut deadlines) = host(
        StatsSettings {
            interval_seconds: 0,
        },
        |_| {},
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    send(&backend, stats("on-demand")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    assert!(deadlines.try_recv().is_err());
    host.shutdown().await;
}

#[tokio::test]
async fn disconnect_releases_a_pending_timed_read_before_the_next_welcome() {
    let (started, mut reads) = mpsc::unbounded_channel();
    let (host, mut deadlines) = host(StatsSettings::default(), |services| {
        services.stats = Arc::new(StallingStats {
            samples: AtomicUsize::new(0),
            started,
        });
    });
    let store = Arc::new(MemoryStore::default());
    let mut backend = host.backend(store.clone()).await;
    ready(&mut backend).await;

    let (_, tick) = bounded(deadlines.recv()).await.unwrap();
    tick.send(()).unwrap();
    let pending_read = bounded(reads.recv()).await.unwrap();
    drop(backend);

    let (duration, reconnect) = bounded(deadlines.recv()).await.unwrap();
    assert_eq!(duration, Duration::from_secs(1));
    reconnect.send(()).unwrap();
    let mut next = host.backend(store).await;
    ready(&mut next).await;
    assert_eq!(pending_read.send(()), Err(()));
    host.shutdown().await;
}

struct StallingStats {
    samples: AtomicUsize,
    started: mpsc::UnboundedSender<oneshot::Sender<()>>,
}

#[async_trait]
impl StatsReader for StallingStats {
    async fn read(&self, _: &[RootSettings], at: Timestamp) -> Result<StatsUpdated, ServiceError> {
        if self.samples.fetch_add(1, Ordering::Relaxed) == 1 {
            let (release, read) = oneshot::channel();
            self.started.send(release).unwrap();
            let _ = read.await;
        }
        Ok(StatsUpdated {
            sampled_at: at,
            source: StatsSource::Host,
            cpu: CpuStats {
                used_cores: None,
                limit_cores: None,
            },
            memory: MemoryStats {
                used_bytes: None,
                limit_bytes: None,
            },
            disks: Vec::new(),
        })
    }
}

fn host(
    settings: StatsSettings,
    configure: impl FnOnce(&mut Services),
) -> (Host, mpsc::UnboundedReceiver<Deadline>) {
    let (clock, deadlines) = mpsc::unbounded_channel();
    let host = Host::configure_services(
        Arc::new(MemoryDisk::default()),
        Services::default(),
        |config, services| {
            config.stats = settings;
            services.clock = Arc::new(ManualClock(clock));
            configure(services);
        },
    );
    (host, deadlines)
}
