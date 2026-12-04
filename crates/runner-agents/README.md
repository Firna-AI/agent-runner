# runner-agents

This crate implements the agent driver of `runner-core` for Claude Code
and Codex. Embed it in a runner that has the agent programs installed.

## Responsibilities

- Discover supported programs and start one process per runner turn.
- Deliver instructions, messages, app notes, and MCP settings.
- Keep gateway credentials private and remove them after process exit.
- Translate provider replies, tool updates, and subagent runs to core events.

## What This Crate Does

`Driver::discover` reads the program paths from `runner_core::Settings`.
It runs each configured program with `--version`. It offers the program
in `hello` only when that version equals the pin. The public constants
`CLAUDE_VERSION` and `CODEX_VERSION` hold the pins: Claude Code 2.1.318
and Codex 0.170.0. A host program can log them, or check its installed
programs against them. Set `agents.claude.path` and `agents.codex.path`
to programs of these versions. Omit a path to disable that agent. The
first runner root is the working directory. Private conversation data
and temporary process files live beside the state file, in a directory
with an `.agents` suffix.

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

## Quick Start

```bash
cargo check --locked -p runner-agents
cargo test --locked -p runner-agents
```

Assign `Arc::new(Driver::discover(&settings).await?)` to
`runner_core::Services::driver` before constructing the runtime. The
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
  `CODEX_VERSION`, checks them, and selects the program.
- [Claude](src/claude/) handles stream-json and the Claude profile.
- [Codex](src/codex/) handles App Server traffic, logins, and thread forks.
- [Session](src/session.rs) serializes provider I/O and closes the process.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Turns and agents](../../docs/turns-and-agents.md)
- [Credential sidecar](../../docs/credential-sidecar.md#the-runner-side)
- [Optional reports](../../docs/optional-reports.md#org-skills)
