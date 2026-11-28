//! Stats wire values from fixture measurements and mock filesystem calls.

use std::path::Path;
use std::sync::Arc;

use runner_core::protocol::ids::RootId;
use runner_core::protocol::stats::{DiskStats, StatsSource};
use runner_core::protocol::wire::{Count, Timestamp};
use runner_core::{RootSettings, StatsReader};
use unimock::{MockFn, Unimock, matching};

use crate::platform::{DiskBlocks, Machine, MockDisk, MockMachine};
use crate::reader::SystemStats;

#[cfg(target_os = "linux")]
#[path = "linux_samples.rs"]
mod linux_samples;

#[tokio::test]
async fn reports_each_roots_available_bytes_and_nulls_in_order() {
    let repo = root("repo", "/project");
    let unavailable = root("unavailable", "/missing");
    let huge = root("huge", "/huge");
    let platform = Unimock::new((
        MockMachine
            .some_call(matching!())
            .returns(Machine::default()),
        MockDisk
            .some_call(matching!((path) if *path == Path::new("/project")))
            .returns(Some(DiskBlocks {
                block_size: 4096,
                total: 10,
                available: 3,
            })),
        MockDisk
            .some_call(matching!((path) if *path == Path::new("/missing")))
            .returns(None),
        MockDisk
            .some_call(matching!((path) if *path == Path::new("/huge")))
            .returns(Some(DiskBlocks {
                block_size: 4096,
                total: u64::MAX,
                available: 1,
            })),
    ));
    let reader = SystemStats::with_platform(Arc::new(platform));
    let time = Timestamp::from_millis(1000).unwrap();
    let stats = reader
        .read(&[repo.clone(), unavailable.clone(), huge.clone()], time)
        .await
        .unwrap();

    assert_eq!(stats.sampled_at, time);
    assert_eq!(stats.source, StatsSource::Host);
    assert_eq!(stats.cpu.used_cores, None);
    assert_eq!(stats.cpu.limit_cores, None);
    assert_eq!(stats.memory.used_bytes, None);
    assert_eq!(stats.memory.limit_bytes, None);
    assert_eq!(
        stats.disks,
        [
            DiskStats {
                root_id: repo.id,
                total_bytes: Some(Count::new(40_960).unwrap()),
                available_bytes: Some(Count::new(12_288).unwrap()),
            },
            DiskStats {
                root_id: unavailable.id,
                total_bytes: None,
                available_bytes: None,
            },
            DiskStats {
                root_id: huge.id,
                total_bytes: None,
                available_bytes: Some(Count::new(4096).unwrap()),
            },
        ]
    );
}

fn root(id: &str, path: &str) -> RootSettings {
    RootSettings {
        id: RootId::new(id).unwrap(),
        path: path.into(),
        base_branch: None,
    }
}
