//! CPU, memory, and disk measurements reported by the runner.

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::ids::RootId;
use crate::wire::{Count, Timestamp};

/// The source of a machine resource sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatsSource {
    /// Linux cgroup v2.
    Cgroup,
    /// The host operating system.
    Host,
}

/// A finite, nonnegative number of CPU cores.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "f64")]
pub struct Cores(f64);

impl Cores {
    /// Validate a CPU measurement.
    pub fn new(value: f64) -> Result<Self, Error> {
        if value.is_finite() && value >= 0.0 {
            Ok(Self(value))
        } else {
            Err(Error::InvalidNumber { kind: "CPU cores" })
        }
    }

    /// Get the measurement in cores.
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for Cores {
    type Error = Error;

    fn try_from(value: f64) -> Result<Self, Error> {
        Self::new(value)
    }
}

/// CPU use and the CPU limit in cores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuStats {
    /// Mean cores used since the previous sample, or null.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub used_cores: Option<Cores>,
    /// The CPU limit in cores, or null.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub limit_cores: Option<Cores>,
}

/// Memory use and the memory limit in bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStats {
    /// The memory used, or null.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub used_bytes: Option<Count>,
    /// The memory limit, or null.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub limit_bytes: Option<Count>,
}

/// One file root's disk capacity in bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskStats {
    /// The measured file root.
    pub root_id: RootId,
    /// The total capacity, or null.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub total_bytes: Option<Count>,
    /// The capacity available to the runner, or null.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub available_bytes: Option<Count>,
}

/// A sample of the runner's machine resources.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsUpdated {
    /// When the sample was taken.
    pub sampled_at: Timestamp,
    /// The source of the measurements.
    pub source: StatsSource,
    /// The CPU measurements.
    pub cpu: CpuStats,
    /// The memory measurements.
    pub memory: MemoryStats,
    /// The disk measurements by file root.
    pub disks: Vec<DiskStats>,
}
