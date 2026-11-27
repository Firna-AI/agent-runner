# runner-receiver

Backends use this crate to communicate with runners over a transport.

## Responsibilities

- Accept connections, confirm and deduplicate events, and give backends
  typed events and commands.

## What This Crate Does

The library builds with no public API.

## Quick Start

```bash
cargo check --locked -p runner-receiver
```

## Development

```bash
cargo test --locked -p runner-receiver
```

### Key Code

- [src/lib.rs](src/lib.rs) is the library root.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Runner protocol](../../docs/protocol.md)
- [Refusals and repairs](../../docs/refusals.md)
