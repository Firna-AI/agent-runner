//! Stats reporting over an active connection with a controllable clock.

use std::sync::Arc;
use std::time::Duration;

use runner_core::protocol::codec::Message;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::wire::Timestamp;
use runner_core::{Clock, Error, MemoryDisk, Services, StatsSettings, async_trait};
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
    let (host, mut deadlines) = host(StatsSettings::default());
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
    let (host, mut deadlines) = host(StatsSettings {
        interval_seconds: 0,
    });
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

fn host(settings: StatsSettings) -> (Host, mpsc::UnboundedReceiver<Deadline>) {
    let (clock, deadlines) = mpsc::unbounded_channel();
    let host = Host::configure_services(
        Arc::new(MemoryDisk::default()),
        Services::default(),
        |config, services| {
            config.stats = settings;
            services.clock = Arc::new(ManualClock(clock));
        },
    );
    (host, deadlines)
}
