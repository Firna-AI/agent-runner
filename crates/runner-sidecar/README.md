# runner-sidecar

This crate holds the credential sidecar library and the `agent-runner-
sidecar` binary.

## Responsibilities

- Serve the model gateway and manage real logins outside the agent boundary.

## What This Crate Does

The library builds with no public API. The binary prints its name and
package version with `--version`.

## Quick Start

```bash
cargo run --locked -p runner-sidecar --bin agent-runner-sidecar -- --version
```

## Development

```bash
cargo test --locked -p runner-sidecar
```

### Key Code

- [src/lib.rs](src/lib.rs) is the library root.
- [src/main.rs](src/main.rs) starts `agent-runner-sidecar`.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Credential sidecar](../../docs/credential-sidecar.md)
