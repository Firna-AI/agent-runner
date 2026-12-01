//! Tests for the reconnect policy without a clock or sleeper.

use std::time::Duration;

use super::ReconnectBackoff;

#[test]
fn doubles_the_delay_to_thirty_seconds_and_resets_after_welcome() {
    let mut backoff = ReconnectBackoff::new();
    let delays = [1, 2, 4, 8, 16, 30, 30, 30].map(Duration::from_secs);
    for delay in delays {
        assert_eq!(backoff.next_delay(), delay);
    }

    backoff.reset();

    assert_eq!(backoff.next_delay(), Duration::from_secs(1));
    assert_eq!(backoff.next_delay(), Duration::from_secs(2));
}
