# runner-cli

This crate composes the standard runner: `runner-core` with the Claude
and Codex drivers, the file and stats reports, and the clients of the
credential sidecar. A host program depends on its library to embed that
runner with its own connection to the backend. Its `agent-runner` binary
runs the same runner for users from a shell or a service. A host program
that needs other services composes
[`runner-core`](../runner-core/README.md) directly.

## Responsibilities

- Compose the standard runner for a host program: the agent drivers, the
  file and stats reports, the sidecar clients, and the state file.
- Run that runner in the `agent-runner` binary, with the configured
  transport and, on Linux, the release updater.
- Serve the stdio MCP proxy and the Git credential helper for each agent
  process.

## What This Crate Does

`agent-runner run --config <file>` reads the runner's TOML settings and
connects to the backend with the configured transport. It offers each
agent program at its pin, and a Claude at or above it for machine turns.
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

The library runs the same runner in a host program.
`Composition::new(settings, connector, helpers)` takes typed
`runner_core::Settings`, the host's `runner_core::Connector`, and the
`runner_core::HelperCommands` that start the runner's two helpers. Run
it through the `runner_core::Runner` trait with a shutdown future. When
it runs, it checks the settings, opens the state file, and discovers the
agent programs. It adds the file and stats reports, the sidecar Git
credential client, and the turn revoker. With `agents.machine_login`
off, it warns through `tracing` when GitHub or provider login variables
are set in the runner environment or `agents.env_file`. With the setting
on, it skips the warning, because a machine turn uses those variables.
A host collects the warning with its own subscriber.
The binary writes its warnings to standard error.

The connector of the host opens each connection, so the library ignores
the `connection` settings. The binary can take the agent programs from
its release install, but the library cannot. So set each agent path in
the settings. `with_filter` shares an output filter with the host.
`with_updater` adds an updater. Without one, the runner does not
update itself. The runner uses the updater only on Linux, and only when
`update.enabled` is on. On macOS, an updater has no effect.
`with_release` sets the release that `hello` offers. The
default is the version, target, and features of this `runner-cli` build,
which `release()` also returns.

`serve_mcp()` and `git_credential(operation)` run the two helpers, as
`agent-runner mcp` and `agent-runner git-credential` do.
`shutdown_signal()` returns a shutdown future that ends on SIGINT or
SIGTERM. Call it in a Tokio runtime with I/O enabled. Tokio keeps its
handlers for these signals for the life of the process. After the
future is dropped, the process no longer stops on SIGINT or SIGTERM by
default. So a host that runs the runner more than once, or keeps working
after it, owns the two signals itself and gives each run its own
shutdown future.

`with_agent_processes` gives the runner an `AgentProcesses` handle that
the host keeps. With the handle, the host can end every agent process of
the runner at once. The library re-exports `AgentProcesses` from
`runner-agents`. So a host can use the handle without a direct dependency
on that crate. [Embed the runner](#embed-the-runner) shows the use.

## Quick Start

### Run the binary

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

Add `machine_login = true` under `[agents]` to let Claude turns use the
own `claude` login of the machine. The setting is off by default. See
[Machine login](../../docs/machine-login.md).

### Embed the runner

This host program depends on `runner-cli`, `runner-core`, and
`runner-transport`. It gives the runner one end of an in-process pipe,
and relays the other end to its backend. Its own executable serves the
two helpers in a hidden `runner-helper` subcommand.

```rust
use std::error::Error;
use std::sync::{Arc, Mutex};

use runner_cli::{AgentProcesses, Composition};
use runner_core::{Connected, Connector, HelperCommands, Runner, Settings, Shutdown, async_trait};
use runner_transport::stdio;
use tokio::io::{DuplexStream, split};

const SETTINGS: &str = r#"
[runner]
id = "host-runner"
state_file = "/var/lib/host/runner-state.json"

[agents.claude]
path = "/opt/host/agents/claude"

[[roots]]
id = "repo"
path = "/srv/repository"
"#;

/// Gives the runner the host's one stream to the backend.
struct HostConnector(Mutex<Option<DuplexStream>>);

#[async_trait]
impl Connector for HostConnector {
    async fn connect(&self) -> Result<Connected, runner_core::Error> {
        let stream = self.0.lock().ok().and_then(|mut slot| slot.take());
        let (input, output) = split(stream.ok_or(runner_core::Error::Disconnected)?);
        Ok(Connected {
            transport: stdio::attach(input, output),
            bearer: None,
            shutdown_on_eof: true,
        })
    }
}

/// Runs the runner on one pipe until the pipe closes or `shutdown` ends.
/// The host owns SIGINT and SIGTERM and makes `shutdown` from them.
/// The host gives each run a clone of the same `AgentProcesses`.
/// After a force stop, the host gives the next run a new `AgentProcesses`.
async fn run_runner(
    backend: DuplexStream,
    shutdown: Shutdown,
    processes: AgentProcesses,
) -> Result<(), Box<dyn Error>> {
    let settings: Settings = toml::from_str(SETTINGS)?;
    let helpers = HelperCommands::new(std::env::current_exe()?)
        .with_mcp_args(["runner-helper", "mcp"])
        .with_git_credential_args(["runner-helper", "git-credential"]);
    let connector = Arc::new(HostConnector(Mutex::new(Some(backend))));
    let composition =
        Composition::new(settings, connector, helpers).with_agent_processes(processes);
    Box::new(composition).run(shutdown).await?;
    Ok(())
}

/// The host calls this on a second stop signal to end every agent process at once.
/// It returns after each one has exited and the runner has tried to remove its files.
/// After the call, each clone of `processes` refuses each agent start.
async fn force_stop_agents(processes: &AgentProcesses) {
    processes.force_stop().await;
}
```

With `shutdown_on_eof`, the runner stops when the host closes the pipe.
After a stream rotation, `run` returns
`runner_core::Error::RestartRequired`. Then start a new `Composition`
with the same state file and a new pipe.

Until a force stop, the host keeps one `AgentProcesses` and gives a clone
to each `Composition` that it runs. A force stop then also waits for the
cleanup of an earlier run, such as the run before a stream rotation. For
example, a host can end `shutdown` on its first stop signal, and call
`force_stop` on its handle on a second one.

The call sends `SIGKILL` at once to the group of each agent process that
the handle holds when the call runs. It returns after each of these agent
processes has exited and the runner has tried to remove its private
files. A removal that fails logs a warning through `tracing`. The call
has no deadline of its own. A host that needs one wraps the call in
its own timeout. A dropped call keeps its kills, and the cleanup goes on.
The [runner-agents README](../runner-agents/README.md#what-this-crate-does)
gives the stop order.

After `force_stop` through any clone, every clone of the handle refuses
each agent start. The turn of a refused start fails with `agent_failed`,
unless Stop or a shutdown ended it. So a host that runs a new runner
after a force stop gives it a new `AgentProcesses`.

The runner runs in the process of the host, so each child of the runner
is also a child of the host. The host keeps each child of the runner
waitable. It does not ignore `SIGCHLD` or set `SA_NOCLDWAIT`. It waits
only for its own children, and only by process ID. The
[agent process requirements](../../docs/turns-and-agents.md#agent-programs-and-processes)
state this rule.

Without the rule, the host or the kernel can reap an agent process
before the last signal to its group. That reap frees the group number.
The runner then logs a warning through `tracing` and sends no further
signal to that group. So a descendant of the agent process can run on
after a stop. When the host ignores `SIGCHLD`, the version probe of an
agent program can fail, so the runner does not offer that agent. An
approved secret run can fail for the same reason.

The runner offers an agent when its program has the pinned version. With
`agents.machine_login` on, it also offers another Claude version at or
above the pin, for machine turns only. `runner_agents::CLAUDE_VERSION`
and `runner_agents::CODEX_VERSION` give the pins, so a host can log them.

Each agent process starts the helpers with the host's executable and the
helper arguments. The hidden subcommand calls the two helper functions
of the library:

```rust
use std::error::Error;

use clap::Subcommand;
use runner_cli::{git_credential, serve_mcp};

#[derive(Subcommand)]
enum Command {
    // The host program's own commands come here.
    /// Serve a helper of the embedded runner for an agent process.
    #[command(subcommand, hide = true)]
    RunnerHelper(RunnerHelper),
}

#[derive(Subcommand)]
enum RunnerHelper {
    /// Serve the runner server over standard input and output.
    Mcp,
    /// Run one Git credential operation, such as `get`.
    GitCredential { operation: String },
}

async fn runner_helper(helper: RunnerHelper) -> Result<(), Box<dyn Error>> {
    match helper {
        RunnerHelper::Mcp => serve_mcp().await?,
        RunnerHelper::GitCredential { operation } => git_credential(&operation).await?,
    }
    Ok(())
}
```

The runner installs the Git helper as
`!'<executable>' 'runner-helper' 'git-credential'`. Git appends its
operation, such as `get`, after the helper arguments. In these
subcommands, write nothing else to standard output. The agent reads MCP
messages from it, and Git reads the credential from it.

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

- [Library](src/lib.rs) exports `Composition`, `serve_mcp`,
  `git_credential`, `shutdown_signal`, and `release`, and re-exports
  `AgentProcesses` from `runner-agents`.
- [Composition](src/composition.rs) builds the standard services and the
  runtime from the host's settings, connector, and helper commands.
- [MCP proxy](src/mcp.rs) serves the runner server over standard input
  and output.
- [Git credential helper](src/git_credential.rs) runs one Git helper
  operation through the private runner socket. Its gateway connects the
  runner to the sidecar.
- [Release and shutdown](src/process.rs) give the release of the build
  and the shutdown future for SIGINT or SIGTERM.
- [Run command](src/main.rs) loads the settings file, sets up the
  configured connector and the updater, and runs a `Composition`.
- [Connector](src/connection.rs) selects and opens the configured transport.
- [Measure command](src/measure.rs) emits a timing record from one live reply.
- [Update commands](src/update.rs) compose the signed release service.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Workspace command reference](../../README.md#commands)
- [Secrets](../../docs/secrets.md)
- [Credential sidecar](../../docs/credential-sidecar.md#github-credentials)
- [Machine login](../../docs/machine-login.md)
