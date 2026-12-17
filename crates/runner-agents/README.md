# runner-agents

This crate implements the agent driver of `runner-core` for Claude Code
and Codex. Embed it in a runner that has the agent programs installed.

## Responsibilities

- Discover supported programs and start one process per runner turn.
- Deliver instructions, messages, app notes, and MCP settings.
- Keep gateway credentials private and remove them after process exit.
- Stop each agent process with its process group, and let a host stop all
  agent processes at once.
- Translate provider replies, tool updates, and subagent runs to core events.

## What This Crate Does

`Driver::discover` reads the program paths from `runner_core::Settings`.
It runs each configured program with `--version`. It offers the program
in `hello` when that version equals the pin. With `agents.machine_login`
on, it also offers another Claude version at or above the pin, for machine
turns only. That offer gives the real version and no gateway login kinds,
as [Claude versions](../../docs/machine-login.md#claude-versions) says. The
public constants `CLAUDE_VERSION` and `CODEX_VERSION` hold the pins:
Claude Code 2.1.318 and Codex 0.170.0. A host program can log them, or
check its installed programs against them. Set `agents.claude.path` and
`agents.codex.path` to programs of these versions. Omit a path to disable
that agent. The first runner root is the working directory. Private
conversation data and temporary process files live beside the state
file, in a directory with an `.agents` suffix.

The driver supplies each turn token through a private Claude profile, a
Codex App Server API-key login, or a private Codex ChatGPT login file.
The driver uses the turn's gateway. Claude uses stream-json and Codex
uses the App Server over stdio.

The optional `agents.env_file` accepts literal `NAME=value` lines with
optional `export` and matching quotes. Provider and runner keys are
filtered from inherited and file-based environment additions. Set
`agents.mcp_file` to a JSON file with an `mcpServers` object and list the
entries to load in `agents.mcp_entries`. Both drivers read these settings.
Each driver registers the private `agent-runner` MCP server from
`AgentStart::runner_mcp` and records the process environment for approved
commands. Codex runs with a private home and disables project-local Codex
config, hooks, and exec policies. The reserved MCP entry and credential
environment come from the runner. Codex still reads project `AGENTS.md`
instructions.

With `agents.machine_login` on and Claude found, `Driver::discover` runs
`claude auth status --json` before it returns, and puts the status in the
Claude offer. `login.check` runs the check again, one check at a time.
The check reads the JSON answer whatever the exit status. A check that
does not end in 10 seconds, cannot start, cannot read the env file, or
gives no valid answer counts as logged out, with a warning that holds
no program output.
A driver that discovers Claude with the setting off refuses Claude
machine turns.

A machine turn keeps the environment of the runner user, and its
`agents.env_file` entries, except names that start with `AGENT_RUNNER_`
and `CLAUDECODE`. The status check uses the same environment. Claude
then starts with `--setting-sources user,project,local`, no
`CLAUDE_CONFIG_DIR` of the runner, no gateway profile, and no prompt cache
setting. The other launch flags, the MCP settings, and the commit author
stay as for a gateway turn. A failed result after the login error
`authentication_failed`, `oauth_org_not_allowed`, or
`cloud_credential_error` ends a machine turn with `AgentError::NoLogin`.
If Claude closes its input during a machine turn, the driver defers new
messages and continues to read the result. A pending control request
also reads the result so it can report the login failure.

When a turn includes a Git credential route, the driver appends the
runner's HTTPS GitHub helper entries to the agent's Git configuration.
The helper uses the same private socket and process key.

Both drivers use the checked attachment paths and metadata provided by
`runner-core`. Codex also receives eligible images and selected skills
as structured input. Steering gives Codex the selected skill paths in
text so it can read them during an active reply. Claude receives the
original message text and uses the extra skill directory when core
supplies one.

Both drivers report when the agent consumes an input. After an interrupt,
Claude reports messages still waiting in its queue, and Codex returns
discarded inputs for the core to send again. Closing a session returns its
queued events in order and identifies any accepted inputs still unconsumed.

Each agent process runs in its own process group. To close an agent
process, the driver sends `SIGTERM` to its group. It waits up to 5 seconds
for each process of the group to exit. A zombie counts as exited. Then it
always sends `SIGKILL` to the group. After this last signal, it waits for
the agent process to exit, with no deadline. It does not wait for the
other processes of the group. Then it reaps the agent process and removes
its temporary process files. The
[agent process requirements](../../docs/turns-and-agents.md#agent-programs-and-processes)
give the reasons for this order.

When the close cannot run to its end, for example when the Tokio runtime
shuts down, the driver sends `SIGKILL` to the group at once. A separate
thread then waits for the agent process, reaps it, and removes its
temporary process files.

A host program can end every agent process at once. It creates one
`AgentProcesses` and gives a clone to each driver through
`Driver::with_processes`. The host calls `force_stop` on the handle. The
call sends `SIGKILL` at once to the group of each agent process that the
handle holds when the call runs. It returns after each of these agent
processes has exited. By then, the driver has reaped each one and has
tried to remove its temporary process files. A removal that fails logs a
warning through `tracing`. The call has no deadline of its own. A host
that needs one wraps the call in its own timeout. A dropped call keeps its
kills, and the cleanup goes on. Without `with_processes`, a driver keeps a
private handle, so no host can force its stop.

After `force_stop` through any clone, every clone of the handle refuses
each agent start. `Driver::start` then returns `AgentError::Failed`, also
for an agent that the driver does not offer. So a driver that the host
creates after a force stop needs a new `AgentProcesses`.

A host program that embeds the driver keeps each child of the runner
waitable. It does not ignore `SIGCHLD` or set `SA_NOCLDWAIT`. It waits
only for its own children, and only by process ID. When the host or the
kernel reaps an agent process before the last signal to its group, the
driver logs a warning through `tracing`. It then sends no further signal
to that group. The
[agent process requirements](../../docs/turns-and-agents.md#agent-programs-and-processes)
give the reason.

## Quick Start

```bash
cargo check --locked -p runner-agents
cargo test --locked -p runner-agents
```

Assign `Arc::new(Driver::discover(&settings).await?)` to
`runner_core::Services::driver` before constructing the runtime. To let
the host force the stop of the agent processes, call
`.with_processes(processes.clone())` on the driver before `Arc::new`.
Here `processes` is an `AgentProcesses` that the host keeps. The
[`runner-cli` library](../runner-cli/README.md#embed-the-runner) does
this for a host program.

## Development

The process fixtures and the schema generator use Python 3.

### Checking a new agent program version

1. Download the candidate Claude Agent SDK or Codex npm package to a
   temporary directory. Run the platform binary's `--version`. Set the
   public pin, `CLAUDE_VERSION` or `CODEX_VERSION` in the driver, to that
   version. Set the same version in the `--version` output of the process
   fixtures under `tests/fixtures/` of this crate and of `runner-cli`.
   The Claude pin is also the lowest version that a machine turn accepts.
   The fixture `tests/fixtures/claude_machine_later.py` prints a later
   version, `2.5.0`. Keep its version above the pin when the pin moves.
   The fixture `tests/fixtures/claude_machine_build.py` prints the pin
   with build metadata, `2.1.318+local`. Move it with the pin.
2. For Claude, compare the candidate SDK declarations and stream-json
   implementation to the initialize, input, settings, and Stop-hook
   frames. Check UUID echoes, text block boundaries, and task notices.
3. For Codex, generate the App Server JSON schema with the candidate
   binary. Regenerate the Rust fields and review the diff.

```bash
schema_dir=$(mktemp -d)
"$AGENT_RUNNER_LIVE_CODEX" app-server generate-json-schema --out "$schema_dir"
python3 crates/runner-agents/tools/generate_codex.py "$schema_dir"
```

4. Update the fixture frames where the provider changed the protocol.
   Run the default process tests. Then set `AGENT_RUNNER_LIVE_CLAUDE` and
   `AGENT_RUNNER_LIVE_CODEX` to the candidate binary paths and run the
   two ignored tests. They send fixture turn tokens to a loopback gateway.

```bash
cargo test --locked -p runner-agents
cargo test --locked -p runner-agents --features live -- --ignored
```

5. Check Claude prompt-cache behavior and dropped-answer recovery against a
   local response capture. Confirm Codex login, resume, and provider
   forks for both login kinds before accepting the new version.

### Key Code

- [Driver](src/driver.rs) defines the public pins `CLAUDE_VERSION` and
  `CODEX_VERSION`, and selects the program.
- [Program](src/program.rs) runs each program with `--version` and applies
  the version rule.
- [Agent processes](src/agent_processes.rs) defines `AgentProcesses`, the
  shared handle that `Driver::with_processes` takes, and its `force_stop`.
- [Claude](src/claude/) handles stream-json and the Claude profile.
- [Machine login](src/machine_login.rs) runs and caches the Claude
  login status check, and names the variables that a machine turn keeps.
- [Environment](src/environment.rs) filters the inherited and file
  variables, and sets the commit author.
- [MCP servers](src/environment/mcp.rs) merges the configured entries, the
  turn servers, and the runner server.
- [Codex](src/codex/) handles App Server traffic, logins, and thread forks.
- [Session](src/session.rs) serializes provider I/O and closes the process.
- [Process lifecycle](src/process_lifecycle.rs) orders the group signals,
  the reap of the agent process, and the removal of its files on each stop
  path.
- [Process platform](src/process_platform.rs) signals the group, reaps the
  agent process, removes its files, and checks the group for live
  processes on each platform.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Platforms](../../docs/architecture.md#platforms)
- [Turns and agents](../../docs/turns-and-agents.md)
- [Agent programs and processes](../../docs/turns-and-agents.md#agent-programs-and-processes)
- [Credential sidecar](../../docs/credential-sidecar.md#the-runner-side)
- [Machine login](../../docs/machine-login.md)
- [Optional reports](../../docs/optional-reports.md#org-skills)
