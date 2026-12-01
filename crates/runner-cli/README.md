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
Stdio hosts handle stream rotation using the restart code in the
[transport protocol](../../docs/protocol.md#transports).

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

## First-start measurement

Build the developer binary below and run it once after each real host
resume. Supply the pinned agent program's path through `[agents.claude]` or
`[agents.codex]` in the settings file.

```bash
cargo build --locked -p runner-cli --features live
agent-runner measure --config runner.toml --agent claude --model claude-haiku-4-5 \
  --placement home --resume-id boot-01 --login-file /path/to/private-login
```

Use `--placement home` for an installation inside the home directory or
`--placement system` for an installation outside it. Give each resume its
own `--resume-id`. The login file holds one API key by default. Set
`--login-kind token` for a Claude subscription token. Omit `--login-file`
to read the login from a pipe or redirected standard input. The command
uses a fresh temporary workspace and sends one prompt directly to the
provider. Keep this developer binary outside a runner deployment.

The command prints one JSON line with `firstProviderEventMs`,
`firstTextMs`, and `totalMs`, measured from CLI entry. The sample includes
the program version probe. It records the placement, resume label,
agent, and model.

## Development

```bash
cargo test --locked -p runner-cli
```

### Key Code

- [Run command](src/main.rs) loads settings and composes the runner.
- [Connector](src/connection.rs) selects and opens the configured transport.
- [Git credential command](src/git_credential.rs) connects the helper to
  the private runner socket and the runner to the sidecar.
- [Measure command](src/measure.rs) emits a timing record from one live reply.
- [Update commands](src/update.rs) compose the signed release service.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Workspace command reference](../../README.md#commands)
- [Secrets](../../docs/secrets.md)
