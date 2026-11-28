//! A clock advanced explicitly by runner integration tests.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use runner_core::protocol::wire::Timestamp;
use runner_core::{Clock, Error, async_trait};
use tokio::sync::Semaphore;

pub(super) struct TestClock {
    millis: AtomicI64,
    sleeps: Semaphore,
}

impl TestClock {
    pub(super) fn new() -> Self {
        Self {
            millis: AtomicI64::new(123),
            sleeps: Semaphore::new(0),
        }
    }

    pub(super) fn resume(&self) {
        self.sleeps.add_permits(1);
    }

    pub(super) fn advance_to(&self, time: Timestamp) {
        self.millis.store(time.as_millis(), Ordering::Relaxed);
        self.resume();
    }
}

#[async_trait]
impl Clock for TestClock {
    fn now(&self) -> Result<Timestamp, Error> {
        Ok(Timestamp::from_millis(self.millis.load(Ordering::Relaxed))?)
    }

    async fn sleep(&self, _: Duration) {
        if let Ok(permit) = self.sleeps.acquire().await {
            permit.forget();
        }
    }
}
