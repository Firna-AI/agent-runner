# Agent runner

A standalone Rust workspace that runs Claude and Codex agents in a sandbox
or on a user's own device. It holds a runner library with its
`agent-runner` binary, a receiver library for any backend, and a
credential sidecar.

```text
backend + receiver <---- one connection ----> agent-runner ----> claude, codex
                                                                     |
                                     model requests with a turn token v
                    provider APIs <---- real login ---- credential sidecar
```

The runner:

- Runs many threads at once. Each thread is one conversation of Claude or
  Codex. Each subagent shows as a read-only child thread.
- Streams the output of the agents as numbered events. A dropped
  connection or a restart loses no event, and each turn gets exactly one
  end.
- Takes messages into a running turn, interrupts, stops, and model,
  effort, and fast mode changes.
- Holds no real login. A sidecar swaps the turn token of each turn for the
  login, outside the reach of the agents.
- With the `agents.machine_login` setting, runs Claude with the own login
  of `claude` on its machine instead, with no sidecar. See
  [Machine login](docs/machine-login.md).
- Runs approved commands with secret values, and masks the values in all
  output.
- Reports the files of the repository and of other folders, and the CPU,
  memory, and disk use of its machine.
- Updates itself from signed releases on Linux. A host that ships the
  runner can turn this off.

The work is in progress. `runner-protocol`, `runner-transport`, and
`runner-receiver` are built. `agent-runner run` uses `runner-core` and
`runner-agents` to run Claude and Codex. A host program can embed the
same runner through the `runner-cli` library. `agent-runner mcp` serves
approved secret runs and backend tools. `runner-sidecar` serves the
credential gateway for Claude, Codex, and GitHub. `runner-files` supplies
file and optional reports, with restore-aware watches in `boat` builds.
`runner-stats` supplies resource measurements on Linux and macOS.
`runner-update` supports signed Linux releases. `agent-runner measure`
times the first reply after a host resume in `live` builds.

## Crates

| Crate | Purpose |
| --- | --- |
| `runner-protocol` | Wire types, versions, capabilities, the event envelope, limits, and the JSON codec. No IO. |
| `runner-transport` | The transport trait and its WebSocket client and server, stdio, and Unix socket implementations. |
| `runner-core` | Threads, turns, the outbox and state file, the output filter, steering, secret runs, and the agent driver trait. |
| `runner-agents` | The Claude and Codex drivers: process start, stream parsing, control messages, credentials, MCP settings. |
| `runner-files` | Roots, tree snapshots, Git changes, reads, diffs, and watches. |
| `runner-stats` | CPU, memory, and disk stats. |
| `runner-update` | Release manifest, download, staging, apply, rollback, and idle swap. |
| `runner-receiver` | The backend library: handshake, confirms, deduplication, cursor storage trait, typed events, commands, secret approvals. |
| `runner-sidecar` | The credential sidecar library and binary. |
| `runner-cli` | The library that composes the standard runner for a host program, and the `agent-runner` binary: `run`, `mcp`, `update`, `measure`, `git-credential`. |
| `xtask` | The gate: format, lint, tests, file length, smoke test. |

A backend depends on `runner-receiver`, which needs only the protocol and
the transport. It never depends on `runner-core`.

## Commands

| Command | Purpose |
| --- | --- |
| `agent-runner run --config <file>` | Runs the runner with the settings of a TOML file. |
| `agent-runner mcp` | The stdio MCP server that `agent-runner run` adds to each agent process. It serves secret runs and backend tools. |
| `agent-runner git-credential` | The Git credential helper that `agent-runner run` gives each agent process. |
| `agent-runner update check --config <file>`, `agent-runner update apply --config <file>` | Stage a newer signed release, and make it active. |
| `agent-runner measure` | Times the first agent start after a host resume. See [first-start measurement](crates/runner-cli/README.md#first-start-measurement). |
| `agent-runner-sidecar` | Runs the credential sidecar. |

## Supported platforms

| Platform | Support |
| --- | --- |
| Linux | Each feature. Approved secret runs require [cgroup delegation](docs/secrets.md#the-run). |
| macOS | Threads, turns, agents, backend tools, file reports with FSEvents watches, and stats from `sysctl` and `statvfs`. No listening-port report and no self-update. |

Windows is not supported.

## Docs

- [Architecture](docs/architecture.md): the components, the crates, the
  trust boundaries, the platforms, the gates, and the terms.
- [Runner protocol](docs/protocol.md): the transports, the handshake, the
  capabilities, the outbox, the commands, the events, and the limits.
- [Refusals and repairs](docs/refusals.md): the events that the receiver
  refuses, and the repair of a refused report.
- [Turns and agents](docs/turns-and-agents.md): the threads, the turns,
  steering, app notes, and the agents.
- [Machine login](docs/machine-login.md): the setting, the status check,
  the login check, and the machine turn of Claude.
- [Credential sidecar](docs/credential-sidecar.md): the turn token, the
  gateway routes, and the accepted risks.
- [Sidecar stores](docs/sidecar-stores.md): the logins, turn revocation,
  and the login and revocation stores.
- [Model usage](docs/model-usage.md): the usage sink, the usage records of
  the gateway, the token counts, and the metered routes.
- [Request hooks](docs/request-hooks.md): the start call and the end call
  of a backend for each model and Git request, and the refusals.
- [Upstream addresses](docs/upstream-addresses.md): the addresses that
  the gateway of a backend may connect to, and the development switch.
- [Secrets](docs/secrets.md): the request, the approval, the run, backend
  tools, and the output filter.
- [Files and stats](docs/files-and-stats.md): the roots, the reports, the
  limits, the attachments, and the stats.
- [Optional reports](docs/optional-reports.md): the listening ports, the
  skills, and the org skills.
- [Updates](docs/updates.md): the signed manifest, the keys of the build,
  the refusals, the rollback, and the off switch.
- [Deployment](docs/deployment.md) shows systemd units and host isolation.

## Provenance

The design comes from the agent runner of
[`Firna-AI/conductive`](https://github.com/Firna-AI/conductive), at commit
`e3a55a956cc4ac78c3ceefcf4eb90dd2d3811292` of 27 November 2026. Conductive
is also the first consumer.

The sources are the crates `cnd-runner` and `cnd-runner-interface`, the
Node helper `runner/sdk-helper`, and parts of `cnd-cli` and
`cnd-credential`. The protocol docs under `docs/protocol/` and the runner
guides under `runner/` gave the guarantees that carry over.

The extraction adapts those guarantees to any backend. The drivers talk
to the agent programs directly, with no Node helper. The backend
connection, the model gateway, the secrets, the tools, the Git
credentials, the attachments, and the release feed now work with any
backend. Names stay product-neutral: no package, identifier, path, or
message carries the brand of a consumer. Docs may name Conductive only as
the source and as a consumer.

This workspace does not edit Conductive. Conductive adopts the library in
a separate change.

## License

This workspace uses the [MIT license](LICENSE).
