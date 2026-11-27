# runner-core

Hosts embed this crate to run threads and turns with their chosen agent
drivers.

## Responsibilities

- Own turn state, event delivery, steering, output filtering, and approved
  secret runs.

## What This Crate Does

The library builds with no public API.

## Quick Start

```bash
cargo check --locked -p runner-core
```

## Development

```bash
cargo test --locked -p runner-core
```

### Key Code

- [src/lib.rs](src/lib.rs) is the library root.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Turns and agents](../../docs/turns-and-agents.md)
- [Secrets](../../docs/secrets.md)
