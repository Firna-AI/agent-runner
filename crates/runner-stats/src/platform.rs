//! Platform measurements before conversion to wire fields.

use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::time::Duration;

use runner_core::protocol::stats::StatsSource;

#[cfg_attr(test, unimock::unimock(api = [MockMachine, MockDisk]))]
pub(super) trait Platform: Send + Sync {
    fn machine(&self) -> Machine;
    fn disk(&self, path: &Path) -> Option<DiskBlocks>;
}

pub(super) struct Machine {
    pub(super) source: StatsSource,
    pub(super) cpu: Option<CpuCounter>,
    pub(super) cpu_limit: Option<f64>,
    pub(super) memory_used: Option<u64>,
    pub(super) memory_limit: Option<u64>,
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            source: StatsSource::Host,
            cpu: None,
            cpu_limit: None,
            memory_used: None,
            memory_limit: None,
        }
    }
}

pub(super) enum CpuCounter {
    #[cfg(target_os = "linux")]
    Cgroup {
        scope: PathBuf,
        usage_micros: u64,
        observed_at: Duration,
    },
    Host {
        busy: u64,
        total: u64,
        cores: u64,
    },
}

#[derive(Clone, Copy)]
pub(super) struct DiskBlocks {
    pub(super) block_size: u64,
    pub(super) total: u64,
    pub(super) available: u64,
}

pub(super) fn statvfs(path: &Path) -> Option<DiskBlocks> {
    let stats = rustix::fs::statvfs(path).ok()?;
    (stats.f_frsize != 0).then_some(DiskBlocks {
        block_size: stats.f_frsize,
        total: stats.f_blocks,
        available: stats.f_bavail,
    })
}
