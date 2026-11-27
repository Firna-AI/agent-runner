# runner-transport

Use this crate to connect a runner and a backend.

## Responsibilities

- Define the transport trait and its WebSocket, stdio, and Unix socket
  implementations.

## What This Crate Does

The library builds with no public API.

## Quick Start

```bash
cargo check --locked -p runner-transport
```

## Development

```bash
cargo test --locked -p runner-transport
```

### Key Code

- [src/lib.rs](src/lib.rs) is the library root.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Runner protocol](../../docs/protocol.md)
