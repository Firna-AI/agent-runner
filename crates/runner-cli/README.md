# runner-cli

This crate builds the `agent-runner` binary for users running agents from a
shell or service.

## Responsibilities

- Compose the runner, its transport, agent drivers, file and stats reports,
  and updater.

## What This Crate Does

The binary prints its name and package version with `--version`. Its
optional `boat` and `org-skills` features enable the matching library features.

## Quick Start

```bash
cargo run --locked -p runner-cli --bin agent-runner -- --version
```

## Development

```bash
cargo test --locked -p runner-cli
```

### Key Code

- [src/main.rs](src/main.rs) starts `agent-runner`.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Workspace command reference](../../README.md#commands)
