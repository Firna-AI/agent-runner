# runner-update

This crate supplies release verification and self-update to the runner.

## Responsibilities

- Verify signed manifests, stage and apply releases, and roll back failed
  releases.

## What This Crate Does

The library builds with no public API.

## Quick Start

```bash
cargo check --locked -p runner-update
```

## Development

```bash
cargo test --locked -p runner-update
```

### Key Code

- [src/lib.rs](src/lib.rs) is the library root.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Updates](../../docs/updates.md)
