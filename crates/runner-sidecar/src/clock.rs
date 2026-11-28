//! Wall time for token expiry and OAuth refresh.

use std::time::{SystemTime, UNIX_EPOCH};

use runner_protocol::wire::Timestamp;

#[cfg_attr(test, unimock::unimock(api = ClockMock))]
pub(crate) trait Clock: Send + Sync {
    fn now(&self) -> Option<Timestamp>;
}

pub(crate) struct WallClock;

impl Clock for WallClock {
    fn now(&self) -> Option<Timestamp> {
        let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        Timestamp::from_millis(i64::try_from(elapsed.as_millis()).ok()?).ok()
    }
}
