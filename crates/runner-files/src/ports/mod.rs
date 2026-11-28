//! Stabilize Linux listening-port observations before notifying the runtime.

mod linux;

use std::collections::BTreeMap;
use std::io;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use runner_core::RootSettings;
use runner_core::protocol::optional_reports::ListeningPort;

use crate::watch::Pending;

use self::linux::ProcPorts;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
/// One listening socket's identity across adjacent samples.
pub struct Socket {
    port: u16,
    address: IpAddr,
    inode: u64,
}

#[cfg_attr(test, unimock::unimock(api = PortScannerMock))]
trait PortScanner: Send + Sync {
    fn scan(&self) -> io::Result<Vec<(Socket, ListeningPort)>>;
}

pub(crate) struct Ports {
    scanner: Arc<dyn PortScanner>,
    state: Mutex<StablePorts>,
}

#[derive(Default)]
struct StablePorts {
    recent: BTreeMap<Socket, TrackedSocket>,
    visible: Vec<ListeningPort>,
}

struct TrackedSocket {
    row: ListeningPort,
    stable: bool,
    missed: bool,
}

impl Ports {
    pub(crate) fn new(roots: Vec<RootSettings>) -> Self {
        Self {
            scanner: Arc::new(ProcPorts { roots }),
            state: Mutex::default(),
        }
    }

    pub(crate) fn current(&self) -> Vec<ListeningPort> {
        self.state
            .lock()
            .map(|state| state.visible.clone())
            .unwrap_or_default()
    }

    pub(crate) async fn run(self: Arc<Self>, pending: Arc<Pending>) {
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let scanner = self.scanner.clone();
            if let Ok(Ok(rows)) = tokio::task::spawn_blocking(move || scanner.scan()).await
                && self.observe(rows)
            {
                pending.ports();
            }
        }
    }

    fn observe(&self, rows: Vec<(Socket, ListeningPort)>) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        state.observe(rows)
    }
}

impl StablePorts {
    fn observe(&mut self, rows: Vec<(Socket, ListeningPort)>) -> bool {
        let mut previous = std::mem::take(&mut self.recent);
        for (socket, row) in rows {
            let stable = previous
                .remove(&socket)
                .is_some_and(|entry| entry.stable || !entry.missed);
            self.recent.insert(
                socket,
                TrackedSocket {
                    row,
                    stable,
                    missed: false,
                },
            );
        }
        for (socket, mut entry) in previous {
            if entry.stable && !entry.missed {
                entry.missed = true;
                self.recent.insert(socket, entry);
            }
        }
        let visible = self
            .recent
            .values()
            .filter(|entry| entry.stable)
            .map(|entry| entry.row.clone())
            .collect::<Vec<_>>();
        let changed = self.visible != visible;
        self.visible = visible;
        changed
    }
}

#[cfg(test)]
#[path = "_tests_/stable.rs"]
mod tests;
