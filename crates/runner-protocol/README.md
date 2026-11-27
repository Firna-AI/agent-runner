# runner-protocol

The runner and backend share wire types through this crate.

## Responsibilities

- Define protocol versions, capabilities, event envelopes, limits, and the
  JSON codec.

## What This Crate Does

The library builds with no public API.

## Quick Start

```bash
cargo check --locked -p runner-protocol
```

## Development

```bash
cargo test --locked -p runner-protocol
```

### Key Code

- [src/lib.rs](src/lib.rs) is the library root.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Runner protocol](../../docs/protocol.md)
