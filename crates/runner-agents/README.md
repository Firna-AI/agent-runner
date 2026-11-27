# runner-agents

This crate supplies Claude and Codex drivers to the runner.

## Responsibilities

- Start agent processes, parse their streams, and manage controls,
  credentials, and MCP settings.

## What This Crate Does

The library builds with no public API. The optional `org-skills`
feature reserves the org skills gate.

## Quick Start

```bash
cargo check --locked -p runner-agents
```

## Development

```bash
cargo test --locked -p runner-agents
```

### Key Code

- [src/lib.rs](src/lib.rs) is the library root.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Turns and agents](../../docs/turns-and-agents.md)
- [Optional reports](../../docs/optional-reports.md#org-skills)
