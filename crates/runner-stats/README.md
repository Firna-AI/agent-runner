# runner-stats

This crate supplies CPU, memory, and disk measurements on Linux and macOS
through the `runner-core` stats service.

## Responsibilities

- Collect CPU and memory measurements from the runner's cgroup or host.
- Report disk capacity and available space for each configured root.

## What This Crate Does

`SystemStats` implements `runner_core::StatsReader`. Each instance keeps
the previous CPU sample. Install it as `runner_core::Services::stats`.
The runner handles connection timing and requests.

Linux reads cgroup v2 and falls back to `/proc` for missing measurements.
macOS reads capacity from `sysctl` and usage from Mach host counters.
Both platforms use `statvfs` for disks and report unavailable values as
null. See the stats contract for the interval setting.

## Quick Start

```bash
cargo check --locked -p runner-stats
```

## Development

```bash
cargo test --locked -p runner-stats
```

### Key Code

- [SystemStats](src/reader.rs) assembles samples and computes CPU use.
- [Linux](src/linux.rs) reads cgroup v2 and procfs.
- [macOS](src/macos.rs) reads sysctl and Mach host statistics.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Files and stats](../../docs/files-and-stats.md#stats)
