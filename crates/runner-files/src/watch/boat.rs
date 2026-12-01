//! Poll once per second for a restore that finishes after watch startup.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

const PERIOD: Duration = Duration::from_secs(1);

pub(super) struct Restore {
    marker: PathBuf,
    first_poll: Instant,
    watches: Vec<oneshot::Sender<()>>,
}

impl Restore {
    pub(super) fn new(marker: &Path) -> Option<Self> {
        (!marker.is_file()).then(|| Self {
            marker: marker.to_owned(),
            first_poll: Instant::now() + PERIOD,
            watches: Vec::new(),
        })
    }

    pub(super) fn subscribe(&mut self) -> oneshot::Receiver<()> {
        let (signal, watch) = oneshot::channel();
        self.watches.push(signal);
        watch
    }

    pub(super) async fn poll(self) {
        let mut interval = interval_at(self.first_poll, PERIOD);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if self.marker.is_file() {
                for watch in self.watches {
                    let _ = watch.send(());
                }
                return;
            }
        }
    }
}
