# runner-core

Hosts embed this crate to run threads and turns with their chosen agent
drivers.

## Responsibilities

- Persist numbered events and turn state, and recover unfinished turns.
- Route ordered input, priority Stop, and app notes to agent sessions.
- Mask credentials before saving output and negotiate adopter extensions.
- Serve approved secret runs and backend tools for each agent process.

## What This Crate Does

`Runtime::new` takes typed `Settings`, release information, a `Disk`, a
`Connector`, and `Services`. Run it through the `Runner` trait with a
shutdown future. `FileDisk` atomically replaces the state file under an
exclusive lock. `MemoryDisk` and the in-process `FakeDriver` support local
integration runs.

An `AgentDriver` starts one `AgentSession` per turn. It receives saved
instructions and a conversation reference when available. The session
reports typed output, app-note receipts, and child lifecycle events. Its
input method can defer work until the session can accept it. The core
waits for the session to close before committing a terminal event.

`FileReporter`, `StatsReader`, and `Updater` supply optional services.
`FileReporter` returns complete captured reports. The runner filters
their display fields, divides file snapshots into parts, and assigns
revisions and refresh command IDs.
`FileOperations` supplies file commands and new capture notifications.
The runner sends read replies on the connection that requested them.

The driver receives checked attachment paths and metadata through
`AgentInput::resolved_attachments`. `AttachmentKind::CodexImage` identifies
attachments eligible for additional Codex image input.
`AgentInput::codex_skills` gives the names and paths to send as structured
Codex skill items. When `AgentStart::skill_directory` supplies an extra
Claude discovery root, pass it to the Claude process as an additional
directory. The runner retains the directory through the turn.

`Reporter` handles negotiated extension commands, initial reports, and
the agent-start hook. `OutputFilter` retains registered tokens and secret
values in memory for the life of the run.

Register `AgentStart::runner_mcp` under `RunnerMcp::NAME` when starting an
agent. Launch the MCP server using `command()` and `args()`. Export the
variables from `env()` to the agent process and its MCP subprocess. Keep
the process key in the environment. Pass the agent's final environment to
`set_agent_environment()` before spawning. The runner uses that snapshot
for approved commands. Use `socket_path()` when a driver needs to mount
or forward the private socket. Embedders can set the MCP executable with
`Runtime::with_mcp_program`.

An embedding host can set `Services::git_credentials` to relay the
turn's GitHub credential request to the sidecar. A private runner server
can call `Services::git_credential` for an authenticated live turn.
Drivers can apply the ordered Git entries from
`AgentStart::git_credential_config` to that agent process.

## Quick Start

```bash
cargo check --locked -p runner-core
cargo test --locked -p runner-core --test runner
```

## Development

```bash
cargo test --locked -p runner-core
```

### Key Code

- [Runtime](src/runtime/mod.rs) composes a runner and handles shutdown.
- [Agent driver and session](src/agent.rs) define provider input and output.
- [Runner MCP configuration](src/secrets/config.rs) supplies the executable, socket, and process key to drivers.
- [Secret and tool service](src/secrets/service.rs) correlates socket calls with backend answers.
- [Journal](src/state/journal.rs) commits state and outbox changes together.
- [Service traits](src/services.rs) define clocks, connectors, reports, and extension hooks.
- [File operations](src/file_service.rs) defines file commands, capture
  notifications, and typed provider inputs.
- [Git credentials](src/git_credentials/mod.rs) relay the authenticated
  turn's request and register the result with the output filter.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Turns and agents](../../docs/turns-and-agents.md)
- [Secrets](../../docs/secrets.md)
