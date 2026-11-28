//! The runner's resource reader and CPU sample history.

use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::time::Duration;

use runner_core::protocol::stats::{Cores, CpuStats, DiskStats, MemoryStats, StatsUpdated};
use runner_core::protocol::wire::{Count, Timestamp};
use runner_core::{RootSettings, ServiceError, StatsReader, async_trait};

#[cfg(target_os = "linux")]
use crate::linux::Linux;
#[cfg(target_os = "macos")]
use crate::macos::MacOs;
use crate::platform::{CpuCounter, Platform};

/// Collect CPU, memory, and disk stats for the runner.
pub struct SystemStats {
    platform: Arc<dyn Platform>,
    previous_cpu: Arc<Mutex<Option<CpuCounter>>>,
}

impl Default for SystemStats {
    fn default() -> Self {
        #[cfg(target_os = "linux")]
        let platform = Arc::new(Linux::default());
        #[cfg(target_os = "macos")]
        let platform = Arc::new(MacOs);
        Self::with_platform(platform)
    }
}

impl SystemStats {
    fn with_platform(platform: Arc<dyn Platform>) -> Self {
        Self {
            platform,
            previous_cpu: Arc::new(Mutex::new(None)),
        }
    }
}

#[async_trait]
impl StatsReader for SystemStats {
    async fn read(
        &self,
        roots: &[RootSettings],
        at: Timestamp,
    ) -> Result<StatsUpdated, ServiceError> {
        let platform = self.platform.clone();
        let previous_cpu = self.previous_cpu.clone();
        let roots = roots.to_vec();
        tokio::task::spawn_blocking(move || {
            let (machine, used_cores) = {
                let mut previous = previous_cpu.lock().or(Err(ServiceError))?;
                let mut machine = platform.machine();
                let sample = machine.cpu.take();
                let used_cores = sample
                    .as_ref()
                    .zip(previous.as_ref())
                    .and_then(|(current, previous)| current.used_since(previous));
                *previous = sample;
                (machine, used_cores)
            };
            let disks = roots
                .into_iter()
                .map(|root| {
                    let blocks = platform.disk(&root.path);
                    DiskStats {
                        root_id: root.id,
                        total_bytes: blocks
                            .and_then(|blocks| blocks.total.checked_mul(blocks.block_size))
                            .and_then(wire_count),
                        available_bytes: blocks
                            .and_then(|blocks| blocks.available.checked_mul(blocks.block_size))
                            .and_then(wire_count),
                    }
                })
                .collect();
            Ok(StatsUpdated {
                sampled_at: at,
                source: machine.source,
                cpu: CpuStats {
                    used_cores,
                    limit_cores: machine.cpu_limit.and_then(|cores| Cores::new(cores).ok()),
                },
                memory: MemoryStats {
                    used_bytes: machine.memory_used.and_then(wire_count),
                    limit_bytes: machine.memory_limit.and_then(wire_count),
                },
                disks,
            })
        })
        .await
        .or(Err(ServiceError))?
    }
}

impl CpuCounter {
    fn used_since(&self, previous: &Self) -> Option<Cores> {
        let used = match (self, previous) {
            #[cfg(target_os = "linux")]
            (
                CpuCounter::Cgroup {
                    scope,
                    usage_micros,
                    observed_at,
                },
                CpuCounter::Cgroup {
                    scope: previous_scope,
                    usage_micros: previous_usage,
                    observed_at: previous_at,
                },
            ) if scope == previous_scope => {
                let used = usage_micros.checked_sub(*previous_usage)?;
                let elapsed = observed_at.checked_sub(*previous_at)?;
                if elapsed.is_zero() {
                    return None;
                }
                Duration::from_micros(used).div_duration_f64(elapsed)
            }
            (
                CpuCounter::Host { busy, total, cores },
                CpuCounter::Host {
                    busy: previous_busy,
                    total: previous_total,
                    cores: previous_cores,
                },
            ) if cores == previous_cores => {
                let busy = busy.checked_sub(*previous_busy)?;
                let total = total.checked_sub(*previous_total)?;
                if total == 0 || busy > total {
                    return None;
                }
                busy as f64 / total as f64 * *cores as f64
            }
            _ => return None,
        };
        Cores::new(used).ok()
    }
}

fn wire_count(value: u64) -> Option<Count> {
    Count::new(value).ok()
}

#[cfg(test)]
#[path = "_tests_/reader_tests.rs"]
mod reader_tests;
