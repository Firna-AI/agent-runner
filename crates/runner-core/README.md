# runner-core

Hosts embed this crate to run threads and turns with their chosen agent
drivers. The [`runner-cli`](../runner-cli/README.md) library composes
it with the standard drivers and services.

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
reports typed output, input consumption, and child lifecycle events. Its
input method can defer work until the session can accept it. An interrupt
reports the messages still queued in the agent and returns abandoned
input to the core for delivery in order. At close, the core signals the
agent, waits for the session and MCP tools to finish, and applies queued
events in order before saving the turn end.

With `AgentSettings::machine_login` on, the runner offers the
`machineLogin` capability. The runtime keeps machine login status only
for Claude. A driver puts the status in its Claude offer and checks it
again for `login.check` through `AgentDriver::check_machine_login`. The
default method returns no status.
The runner admits each turn against the offers in its connection's
`hello`. A machine turn without a machine offer gives
`agent_unavailable`. A current status that does not confirm a login gives
`no_login`. A driver returns `AgentError::NoLogin` when a machine turn
fails for its login, and the turn ends with the code `no_login`. A
machine turn has no turn token, no revocation, and no Git credential
relay.

`FileReporter`, `StatsReader`, and `Updater` supply optional services.
`FileReporter` returns complete captured reports. The runner filters
their display fields, divides file snapshots into parts, and assigns
revisions and refresh command IDs.
`FileOperations` supplies file commands and new capture notifications.
The runner sends read replies on the connection that requested them.

The driver receives checked attachment paths and metadata through
`AgentInput::attachments`. `AttachmentKind::CodexImage` identifies
attachments eligible for additional Codex image input.
`AgentInput::codex_skills` gives the names and paths to send as structured
Codex skill items. When `AgentStart::skill_directory` supplies an extra
Claude discovery root, pass it to the Claude process as an additional
directory. The runner retains the directory through the turn.

`Reporter` handles negotiated extension commands, initial reports, and
the agent-start hook. `OutputFilter` retains registered tokens and secret
values in memory for the life of the run.

Register `AgentStart::runner_mcp` under `RunnerMcp::NAME` when starting an
agent. Launch the MCP server with the program from `command()` and the
arguments from `args()`. Export the variables from `env()` to the agent
process and its MCP subprocess. Keep the process key in the environment.
Pass the agent's final environment to `set_agent_environment()` before
spawning. The runner uses that snapshot for approved commands on Linux
hosts with cgroup delegation. Use `socket_path()` when a driver needs to
mount or forward the private socket. Driver tests can build a
`RunnerMcp` with `RunnerMcp::new` or `RunnerMcp::with_helpers`.

`HelperCommands` holds the program and the arguments that start the
runner's two helpers: the MCP server and the Git credential helper.
`HelperCommands::new(program)` uses the `mcp` and `git-credential`
arguments of the `agent-runner` binary. A host program that serves the
helpers in its own subcommands replaces them with `with_mcp_args` and
`with_git_credential_args`. Pass the commands to `Runtime::with_helpers`.
`Runtime::with_mcp_program` sets only the program of both helpers, and
keeps their arguments. `RunnerMcp::helpers()` returns the commands.

The private runner server uses `Services::git_credentials` to relay GitHub
credential requests for authenticated agent processes to the sidecar.
When `AgentStart::git_credential_config()` returns a value, append its
`entries()` in order to the agent's Git configuration. The entries reset
inherited helpers for HTTPS GitHub. They then install the helper
`!'<program>' '<arg>' ...`, with the program and each Git credential
argument in single quotes. Git appends its operation, such as `get`,
after the arguments. Git uses the socket and process key from
`RunnerMcp::env()`.

## Quick Start

```bash
cargo check --locked -p runner-core
cargo test --locked -p runner-core --test runner
```

A host program that chooses its own services runs the runtime as below.
Here the host program also serves the two helpers in its hidden
`runner-helper` subcommand. The
[`runner-cli` library](../runner-cli/README.md#embed-the-runner) does the
same with the standard services.

```rust
use std::path::PathBuf;
use std::sync::Arc;

use runner_core::protocol::handshake::Release;
use runner_core::{
    Connector, Error, FileDisk, HelperCommands, Runner, Runtime, Services, Settings, Shutdown,
};

async fn run(
    settings: Settings,
    release: Release,
    connector: Arc<dyn Connector>,
    services: Services,
    program: PathBuf,
    shutdown: Shutdown,
) -> Result<(), Error> {
    let helpers = HelperCommands::new(program)
        .with_mcp_args(["runner-helper", "mcp"])
        .with_git_credential_args(["runner-helper", "git-credential"]);
    let disk = FileDisk::open(settings.runner.state_file.clone()).await?;
    let runtime = Runtime::new(settings, release, Arc::new(disk), connector, services)?
        .with_helpers(helpers);
    Box::new(runtime).run(shutdown).await
}
```

## Development

```bash
cargo test --locked -p runner-core
```

### Key Code

- [Runtime](src/runtime/mod.rs) composes a runner, takes the helper
  commands, and handles shutdown.
- [Agent driver and session](src/agent.rs) define provider input and output.
- [Driver adapter](src/runtime/driver.rs) applies the machine-login setting
  to driver offers, checks, and starts.
- [Turn admission](src/runtime/admission.rs) checks the identity and the
  credential of a `turn` before the runner reserves it.
- [Login check](src/runtime/login_check.rs) admits machine turns and
  answers `login.check` with a fresh status.
- [Connection replies](src/runtime/connection_reply.rs) runs direct
  replies off the engine loop and sends each on its own connection.
- [Helper commands and runner MCP settings](src/secrets/config.rs) define
  `HelperCommands` and `RunnerMcp`. They supply the helper commands, the
  socket, and the process key to drivers.
- [Secret and tool service](src/secrets/service.rs) correlates socket calls with backend answers.
- [Journal](src/state/journal.rs) commits state and outbox changes together.
- [Service traits](src/services.rs) define clocks, connectors, reports, and extension hooks.
- [File operations](src/file_service.rs) defines file commands, capture
  notifications, and typed provider inputs.
- [Git credentials](src/git_credentials/mod.rs) relay the authenticated
  turn's request and register the result with the output filter.
- [Git helper configuration](src/git_credentials/launch.rs) supplies the
  ordered Git settings for the driver, and quotes the helper command.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Turns and agents](../../docs/turns-and-agents.md)
- [Secrets](../../docs/secrets.md)
- [Machine login](../../docs/machine-login.md)
