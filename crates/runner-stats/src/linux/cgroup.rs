//! Discovery and measurement of the runner's cgroup v2 hierarchy.

use std::path::{Component, Path, PathBuf};

use runner_core::protocol::stats::StatsSource;

use crate::platform::{CpuCounter, Machine};

use super::LinuxSource;

pub(super) fn read(files: &dyn LinuxSource) -> Option<Machine> {
    let groups = files.read(Path::new("/proc/self/cgroup"))?;
    let group = groups.lines().find_map(|line| line.strip_prefix("0::"))?;
    let group = absolute_path(group)?;
    let mounts = files.read(Path::new("/proc/self/mountinfo"))?;
    let (root, mount) = mounts
        .lines()
        .filter_map(cgroup_mount)
        .filter(|(root, _)| group.starts_with(root))
        .min_by_key(|(root, _)| root.components().count())?;
    let leaf = mount.join(group.strip_prefix(root).ok()?);
    let cpu = files
        .read(&leaf.join("cpu.stat"))
        .and_then(|text| usage_micros(&text, group == Path::new("/")))
        .map(|usage_micros| CpuCounter::Cgroup {
            scope: leaf.clone(),
            usage_micros,
            observed_at: files.monotonic(),
        });
    let memory_used = files
        .read(&leaf.join("memory.current"))
        .and_then(|text| text.trim().parse().ok());
    let mut cpu_limit = None::<f64>;
    let mut memory_limit = None::<u64>;
    for group in leaf.ancestors() {
        if let Some(quota) = files
            .read(&group.join("cpu.max"))
            .and_then(|text| quota_cores(&text))
        {
            cpu_limit = Some(cpu_limit.map_or(quota, |old| old.min(quota)));
        }
        if let Some(limit) = files
            .read(&group.join("cpuset.cpus.effective"))
            .and_then(|text| cpuset_cores(&text))
        {
            let limit = limit as f64;
            cpu_limit = Some(cpu_limit.map_or(limit, |old| old.min(limit)));
        }
        if let Some(limit) = files
            .read(&group.join("memory.max"))
            .and_then(|text| text.trim().parse::<u64>().ok())
        {
            memory_limit = Some(memory_limit.map_or(limit, |old| old.min(limit)));
        }
        if group == mount {
            break;
        }
    }
    let source = if cpu.is_some()
        || cpu_limit.is_some()
        || memory_used.is_some()
        || memory_limit.is_some()
    {
        StatsSource::Cgroup
    } else {
        StatsSource::Host
    };
    Some(Machine {
        source,
        cpu,
        cpu_limit,
        memory_used,
        memory_limit,
    })
}

fn cgroup_mount(line: &str) -> Option<(PathBuf, PathBuf)> {
    let (fields, filesystem) = line.split_once(" - ")?;
    if filesystem.split_whitespace().next()? != "cgroup2" {
        return None;
    }
    let mut fields = fields.split_whitespace().skip(3);
    Some((mount_path(fields.next()?)?, mount_path(fields.next()?)?))
}

fn mount_path(path: &str) -> Option<PathBuf> {
    absolute_path(
        &path
            .replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\012", "\n")
            .replace("\\134", "\\"),
    )
}

fn absolute_path(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    (path.is_absolute() && !path.components().any(|part| part == Component::ParentDir))
        .then(|| path.to_owned())
}

fn usage_micros(text: &str, namespace_root: bool) -> Option<u64> {
    // Older kernels include steal time in the root cgroup's usage_usec.
    if namespace_root
        && let Some(executed) = cpu_stat_field(text, "user_usec")
            .and_then(|user| user.checked_add(cpu_stat_field(text, "system_usec")?))
    {
        return Some(executed);
    }
    cpu_stat_field(text, "usage_usec")
}

fn cpu_stat_field(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next()? == name)
            .then(|| fields.next()?.parse().ok())
            .flatten()
    })
}

fn quota_cores(text: &str) -> Option<f64> {
    let mut fields = text.split_whitespace();
    let quota = fields.next()?.parse::<u64>().ok()?;
    let period = fields.next()?.parse::<u64>().ok()?;
    (period != 0).then_some(quota as f64 / period as f64)
}

fn cpuset_cores(text: &str) -> Option<u64> {
    let mut last_cpu = None;
    let mut count = 0u64;
    for range in text.trim().split(',') {
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let first = first.parse::<u64>().ok()?;
        let last = last.parse::<u64>().ok()?;
        if last_cpu.is_some_and(|previous| previous >= first) {
            return None;
        }
        count = count.checked_add(last.checked_sub(first)?.checked_add(1)?)?;
        last_cpu = Some(last);
    }
    Some(count)
}
