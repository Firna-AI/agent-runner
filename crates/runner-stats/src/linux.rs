//! Resource measurements from Linux cgroup v2 and procfs.

mod cgroup;

use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::platform::{CpuCounter, DiskBlocks, Machine, Platform, statvfs};

#[cfg_attr(test, unimock::unimock(api = TextFilesMock))]
pub(super) trait TextFiles: Send + Sync {
    fn read(&self, path: &Path) -> Option<String>;
}

pub(super) struct Linux {
    pub(super) files: Arc<dyn TextFiles>,
}

struct ProcFiles;

impl TextFiles for ProcFiles {
    fn read(&self, path: &Path) -> Option<String> {
        fs::read_to_string(path).ok()
    }
}

impl Default for Linux {
    fn default() -> Self {
        Self {
            files: Arc::new(ProcFiles),
        }
    }
}

impl Platform for Linux {
    fn machine(&self) -> Machine {
        let mut machine = cgroup::read(&*self.files).unwrap_or_default();
        if (machine.cpu.is_none() || machine.cpu_limit.is_none())
            && let Some(text) = self.files.read(Path::new("/proc/stat"))
        {
            let cores = logical_cores(&text);
            machine.cpu = machine.cpu.or_else(|| host_cpu(&text, cores?));
            machine.cpu_limit = machine.cpu_limit.or(cores.map(|count| count as f64));
        }
        if (machine.memory_used.is_none() || machine.memory_limit.is_none())
            && let Some(text) = self.files.read(Path::new("/proc/meminfo"))
        {
            let total = memory_bytes(&text, "MemTotal:");
            machine.memory_used = machine
                .memory_used
                .or_else(|| total?.checked_sub(memory_bytes(&text, "MemAvailable:")?));
            machine.memory_limit = machine.memory_limit.or(total);
        }
        machine
    }

    fn disk(&self, path: &Path) -> Option<DiskBlocks> {
        statvfs(path)
    }
}

fn logical_cores(stat: &str) -> Option<u64> {
    let cores = stat
        .lines()
        .filter_map(|line| line.split_whitespace().next()?.strip_prefix("cpu"))
        .filter(|index| index.parse::<u32>().is_ok())
        .count() as u64;
    (cores != 0).then_some(cores)
}

fn host_cpu(stat: &str, cores: u64) -> Option<CpuCounter> {
    let mut fields = stat.lines().next()?.split_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    let mut ticks = [0u64; 8];
    for (index, tick) in ticks.iter_mut().enumerate() {
        match fields.next() {
            Some(value) => *tick = value.parse().ok()?,
            None if index >= 4 => break,
            None => return None,
        }
    }
    let total = ticks.into_iter().try_fold(0u64, u64::checked_add)?;
    let busy = total.checked_sub(ticks[3])?.checked_sub(ticks[4])?;
    Some(CpuCounter::Host { busy, total, cores })
}

fn memory_bytes(text: &str, key: &str) -> Option<u64> {
    let mut fields = text
        .lines()
        .find_map(|line| line.strip_prefix(key))?
        .split_whitespace();
    let kib = fields.next()?.parse::<u64>().ok()?;
    if fields.next()? != "kB" {
        return None;
    }
    kib.checked_mul(1024)
}
