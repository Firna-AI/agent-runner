# runner-cli

This crate builds the `agent-runner` binary for users running agents from a
shell or service.

## Responsibilities

- Compose the runner, its transport, agent drivers, file and stats reports,
  and updater.
- Start the stdio MCP proxy for an agent process.

## What This Crate Does

`agent-runner run --config <file>` reads the runner's TOML settings and
connects to the backend with the configured transport. The runner offers
each configured agent program whose version matches a supported pin.
See [runner-agents](../runner-agents/README.md) for paths and versions.

`agent-runner mcp` uses `AGENT_RUNNER_SOCKET` and `AGENT_RUNNER_KEY` to
relay requests for approved secret runs and backend tools to the runner.

`agent-runner git-credential get` reads Git's credential fields and
asks the private runner socket for the active turn's HTTPS GitHub
credential. `agent-runner git-credential token` prints the token for the
GitHub CLI. Both operations use `AGENT_RUNNER_SOCKET` and
`AGENT_RUNNER_KEY` from the agent process environment.

`agent-runner update check --config <file>` stages a signed release on
Linux. `agent-runner update apply --config <file>` activates it as the
install owner. A supervisor adds `--startup` to record a launch attempt
and restore the predecessor after a failed start. The
[updater README](../runner-update/README.md#quick-start) shows how to
configure the install root and supervisor.

The binary prints its name and package version with `--version`.

## Quick Start

```bash
cargo run --locked -p runner-cli --bin agent-runner -- --version
cargo run --locked -p runner-cli --bin agent-runner -- run --config runner.toml
```

Use this configuration with a host that exchanges runner messages over
the program's standard input and output.

```toml
[runner]
id = "local-runner"
state_file = "./runner-state.json"

[connection]
transport = "stdio"

[[roots]]
id = "repo"
path = "/absolute/path/to/repository"
```

Set `connection.transport` to `websocket` with `url` and `token_file`, or
to `unix` with `socket`, to use a listening backend. `websocket` is the
default transport.

## Development

```bash
cargo test --locked -p runner-cli
```

### Key Code

- [Run command](src/main.rs) loads settings and composes the runner.
- [Connector](src/connection.rs) selects and opens the configured transport.
- [Git credential command](src/git_credential.rs) connects the helper to
  the private runner socket and the runner to the sidecar.
- [Update commands](src/update.rs) compose the signed release service.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Workspace command reference](../../README.md#commands)
- [Secrets](../../docs/secrets.md)
