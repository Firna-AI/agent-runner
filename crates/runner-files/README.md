# runner-files

This crate supplies file reporting and watches to the runner.

## Responsibilities

- Report configured roots, tree snapshots, Git changes, reads, and diffs.

## What This Crate Does

The library builds with no public API. The optional `boat` feature
reserves the restore-marker gate.

## Quick Start

```bash
cargo check --locked -p runner-files
```

## Development

```bash
cargo test --locked -p runner-files
```

### Key Code

- [src/lib.rs](src/lib.rs) is the library root.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Files and stats](../../docs/files-and-stats.md)
