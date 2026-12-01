//! Reconnect delays for a runner connection.

use std::time::Duration;

const FIRST_DELAY_SECONDS: u64 = 1;
const MAX_DELAY_SECONDS: u64 = 30;

/// Delay policy for failed and dropped connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectBackoff {
    next_seconds: u64,
}

impl ReconnectBackoff {
    /// Start with the first reconnect delay.
    pub const fn new() -> Self {
        Self {
            next_seconds: FIRST_DELAY_SECONDS,
        }
    }

    /// Get the next delay and advance the policy.
    pub fn next_delay(&mut self) -> Duration {
        let delay = Duration::from_secs(self.next_seconds);
        self.next_seconds = (self.next_seconds * 2).min(MAX_DELAY_SECONDS);
        delay
    }

    /// Restore the first delay after receiving a protocol `welcome`.
    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

impl Default for ReconnectBackoff {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "_tests_/backoff_tests.rs"]
mod backoff_tests;
