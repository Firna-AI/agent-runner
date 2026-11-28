//! Fixture procfs and cgroup v2 samples.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use runner_core::StatsReader;
use runner_core::protocol::stats::{Cores, StatsSource, StatsUpdated};
use runner_core::protocol::wire::{Count, Timestamp};
use unimock::{MockFn, Unimock, matching};

use crate::linux::{Linux, LinuxSourceMock};
use crate::reader::SystemStats;

const PROC_CGROUP: &str = "/proc/self/cgroup";
const PROC_MOUNTINFO: &str = "/proc/self/mountinfo";
const PROC_STAT: &str = "/proc/stat";
const PROC_MEMINFO: &str = "/proc/meminfo";
const ROOT_CPU_STAT: &str = "/control/cgroup mount/cpu.stat";
const CPU_STAT: &str = "/control/cgroup mount/team/runner/cpu.stat";
const ROOT_CPU_MAX: &str = "/control/cgroup mount/cpu.max";
const TEAM_CPU_MAX: &str = "/control/cgroup mount/team/cpu.max";
const CPU_MAX: &str = "/control/cgroup mount/team/runner/cpu.max";
const CPUSET: &str = "/control/cgroup mount/team/runner/cpuset.cpus.effective";
const TEAM_MEMORY_MAX: &str = "/control/cgroup mount/team/memory.max";
const MEMORY_MAX: &str = "/control/cgroup mount/team/runner/memory.max";
const MEMORY_CURRENT: &str = "/control/cgroup mount/team/runner/memory.current";

#[tokio::test]
async fn prefers_nested_cgroup_usage_and_tighter_ancestor_limits() {
    let (reader, files) = fixtures(
        &[
            (PROC_CGROUP, include_str!("fixtures/cgroup.txt")),
            (PROC_MOUNTINFO, include_str!("fixtures/mountinfo.txt")),
            (CPU_STAT, "usage_usec 500000\nuser_usec 300000\n"),
            (CPU_MAX, "250000 100000\n"),
            (TEAM_CPU_MAX, "150000 100000\n"),
            (ROOT_CPU_MAX, "max 100000\n"),
            (CPUSET, "0-1,4\n"),
            (MEMORY_CURRENT, "8192\n"),
            (MEMORY_MAX, "max\n"),
            (TEAM_MEMORY_MAX, "16384\n"),
            (PROC_STAT, include_str!("fixtures/stat.txt")),
            (PROC_MEMINFO, include_str!("fixtures/meminfo.txt")),
        ],
        &[1, 4],
    );

    let first = read(&reader, 1000).await;
    assert_eq!(first.source, StatsSource::Cgroup);
    assert_eq!(first.cpu.used_cores, None);
    assert_eq!(first.cpu.limit_cores, Some(Cores::new(1.5).unwrap()));
    assert_eq!(first.memory.used_bytes, Some(Count::new(8192).unwrap()));
    assert_eq!(first.memory.limit_bytes, Some(Count::new(16384).unwrap()));

    files
        .lock()
        .unwrap()
        .insert(CPU_STAT, "usage_usec 2000000\n");
    let second = read(&reader, 31_000).await;
    assert_eq!(second.sampled_at.as_millis(), 31_000);
    assert_eq!(second.cpu.used_cores, Some(Cores::new(0.5).unwrap()));
}

#[tokio::test]
async fn root_cgroup_uses_user_and_system_time_when_usage_includes_steal() {
    let (reader, files) = fixtures(
        &[
            (PROC_CGROUP, "0::/\n"),
            (
                PROC_MOUNTINFO,
                "42 29 0:38 / /control/cgroup\\040mount ro - cgroup2 cgroup rw\n",
            ),
            (
                ROOT_CPU_STAT,
                "usage_usec 600000\nuser_usec 200000\nsystem_usec 100000\n",
            ),
        ],
        &[1, 3],
    );
    assert_eq!(read(&reader, 1000).await.cpu.used_cores, None);
    files.lock().unwrap().insert(
        ROOT_CPU_STAT,
        "usage_usec 4600000\nuser_usec 900000\nsystem_usec 400000\n",
    );
    let second = read(&reader, 3000).await;
    assert_eq!(second.source, StatsSource::Cgroup);
    assert_eq!(second.cpu.used_cores, Some(Cores::new(0.5).unwrap()));
}

#[tokio::test]
async fn uses_proc_stat_and_available_memory_when_cgroup_is_unavailable() {
    let (reader, files) = fixtures(
        &[
            (PROC_STAT, include_str!("fixtures/stat.txt")),
            (PROC_MEMINFO, include_str!("fixtures/meminfo.txt")),
        ],
        &[],
    );
    let first = read(&reader, 1000).await;
    assert_eq!(first.source, StatsSource::Host);
    assert_eq!(first.cpu.used_cores, None);
    assert_eq!(first.cpu.limit_cores, Some(Cores::new(2.0).unwrap()));
    assert_eq!(
        first.memory.limit_bytes,
        Some(Count::new(1_024_000).unwrap())
    );
    assert_eq!(first.memory.used_bytes, Some(Count::new(768_000).unwrap()));

    files.lock().unwrap().insert(
        PROC_STAT,
        "cpu  70 0 20 270 20 3 6 11 80 3\ncpu0 50\ncpu1 20\nintr 1\n",
    );
    let second = read(&reader, 2000).await;
    assert_eq!(second.cpu.used_cores, Some(Cores::new(0.54).unwrap()));
}

#[tokio::test]
async fn falls_back_per_measure_and_drops_the_cpu_baseline_on_source_changes() {
    let (reader, files) = fixtures(
        &[
            (PROC_CGROUP, include_str!("fixtures/cgroup.txt")),
            (PROC_MOUNTINFO, include_str!("fixtures/mountinfo.txt")),
            (CPU_STAT, "usage_usec 500000\n"),
            (CPU_MAX, "max 100000\n"),
            (CPUSET, "1\n"),
            (MEMORY_CURRENT, "malformed\n"),
            (MEMORY_MAX, "1024000\n"),
            (PROC_STAT, include_str!("fixtures/stat.txt")),
            (PROC_MEMINFO, include_str!("fixtures/meminfo.txt")),
        ],
        &[1, 3],
    );
    let first = read(&reader, 1000).await;
    assert_eq!(first.source, StatsSource::Cgroup);
    assert_eq!(first.cpu.limit_cores, Some(Cores::new(1.0).unwrap()));
    assert_eq!(first.memory.used_bytes, Some(Count::new(768_000).unwrap()));

    files.lock().unwrap().remove(CPU_STAT);
    assert_eq!(read(&reader, 2000).await.cpu.used_cores, None);
    files
        .lock()
        .unwrap()
        .insert(CPU_STAT, "usage_usec 2000000\n");
    assert_eq!(read(&reader, 3000).await.cpu.used_cores, None);
}

type Files = HashMap<&'static str, &'static str>;

fn fixtures(
    contents: &[(&'static str, &'static str)],
    seconds: &[u64],
) -> (SystemStats, Arc<Mutex<Files>>) {
    let files = Arc::new(Mutex::new(contents.iter().copied().collect::<Files>()));
    let simulated = files.clone();
    let read = LinuxSourceMock::read
        .each_call(matching!(_))
        .answers_arc(Arc::new(move |_, path: &Path| {
            simulated
                .lock()
                .unwrap()
                .get(path.to_str()?)
                .map(|text| (*text).to_owned())
        }));
    let reader = if seconds.is_empty() {
        Unimock::new(read)
    } else {
        let times = Mutex::new(seconds.iter().copied().collect::<VecDeque<_>>());
        Unimock::new((
            read,
            LinuxSourceMock::monotonic
                .each_call(matching!())
                .answers_arc(Arc::new(move |_| {
                    Duration::from_secs(times.lock().unwrap().pop_front().unwrap())
                })),
        ))
    };
    let reader = SystemStats::with_platform(Arc::new(Linux {
        source: Arc::new(reader),
    }));
    (reader, files)
}

async fn read(reader: &dyn StatsReader, millis: i64) -> StatsUpdated {
    reader
        .read(&[], Timestamp::from_millis(millis).unwrap())
        .await
        .unwrap()
}
