# runner-stats

This crate supplies machine resource reports to the runner.

## Responsibilities

- Collect CPU, memory, and disk measurements on supported platforms.

## What This Crate Does

The library builds with no public API.

## Quick Start

```bash
cargo check --locked -p runner-stats
```

## Development

```bash
cargo test --locked -p runner-stats
```

### Key Code

- [src/lib.rs](src/lib.rs) is the library root.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Files and stats](../../docs/files-and-stats.md#stats)
