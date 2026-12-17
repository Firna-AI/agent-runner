# Architecture

This doc describes the parts of the workspace, the responsibility of each
part, and the trust boundaries between them. It also gives the data
flows, the platforms, the gates, and the terms that the other docs use.
These docs hold the requirements:

- [Runner protocol](protocol.md): the connection between a runner and its
  backend, and its messages. [Refusals and repairs](refusals.md) gives the
  events that the receiver refuses.
- [Turns and agents](turns-and-agents.md): the threads, the turns,
  steering, app notes, and the agents. [Machine login](machine-login.md)
  gives the turns of Claude with its own login on the runner machine.
- [Credential sidecar](credential-sidecar.md): the turn token and the
  gateway. [Sidecar stores](sidecar-stores.md) gives the logins and stores.
  [Model usage](model-usage.md) gives the usage records of the gateway.
  [Request hooks](request-hooks.md) gives the calls of a backend at the
  start and the end of each request.
  [Upstream addresses](upstream-addresses.md) gives the addresses that
  the gateway of a backend may connect to.
- [Secrets](secrets.md): approved runs with secret values, backend tools,
  and the output filter.
- [Files and stats](files-and-stats.md): the roots, the file reports, the
  attachments, and the stats. [Optional reports](optional-reports.md)
  gives the ports, the skills, and the org skills.
- [Updates](updates.md): signed releases and self-update.

## Components

- The **runner** runs agents on one machine: a sandbox or a user's own
  device. It takes commands from one backend, drives the agent programs,
  and sends their output back as numbered events. It also reports files
  and stats, runs approved commands with secret values, and can update
  itself.
- The **agent programs** are `claude` and `codex`. The runner starts one
  agent process for each turn. It talks to `claude` through its
  stream-json input and output, and to `codex app-server` through its
  JSON-RPC. No Node helper sits between them (Decision 2).
- The **backend** is any service that sends commands to runners and
  stores their events. It uses the **receiver** library for the protocol.
  The receiver needs only the protocol and the transport.
- The **sidecar** holds the real logins of the agents. It serves the
  **gateway**. The gateway takes each model request with a turn token,
  adds the real login, and sends the request on to the provider
  (Decision 4). A backend can serve the same gateway with its own stores.
- The **feed** is an HTTPS address that serves signed release manifests
  and their parts.

```text
backend + receiver <-- one connection: commands, numbered events --> runner
        |                                                              |
        | signs each turn token                    one agent process   |
        |                                          for each turn       v
        +-- turn token in the turn command --------------------> agent process
                                                                       |
                                   model request with the turn token   |
                                                                       v
provider API <------- request with the real login ------- sidecar (gateway)

feed ------ signed manifest and parts ------> runner (Linux only)
```

## Crates

One Cargo workspace holds small crates. Names stay product-neutral. Each
part then has one owner, and the receiver needs only the protocol and the
transport.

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

The dependency direction:

- `runner-cli -> runner-core -> runner-protocol`.
- `runner-receiver -> runner-transport -> runner-protocol`.
- The receiver never depends on `runner-core`.
- `runner-agents`, `runner-files`, `runner-stats`, and `runner-update`
  implement traits of `runner-core`. `runner-cli` composes them. Its
  library takes the backend connection from a host program. Its binary
  adds the configured transport and the updater.
- `runner-sidecar` depends only on `runner-protocol` among the workspace
  crates, for the turn token format. So a backend that signs turn tokens
  and a sidecar that checks them share one implementation.

## Trust boundaries

- **The agent boundary** holds the runner, each agent process, and each
  process that they start. These processes can run as one user, and each
  of them can then read the files of that user. So the runner holds no
  real login. It gets a turn token for each turn, and a secret value only
  for one approved run. With `agents.machine_login` on, the machine login
  lies inside this boundary.
- **The sidecar boundary** holds the real logins and their refresh
  tokens. The sidecar runs in another container, as another user, or on
  another host. Reason: a process of the agent user can read each file of
  that user. When a backend serves the gateway, the backend and its login
  store hold this boundary.
- **The backend** holds the check of each runner token, the private key
  that signs turn tokens, the secret values, and the backend tools. It
  decides which turns run.
- **The builder** holds the private keys that sign releases. Each build
  holds only the public keys.

These rules hold at the boundaries:

- No command carries a real login. A `turn` command carries a turn token
  and the gateway URL of its agent. A machine turn carries neither.
- A `secret.grant` command carries the values of one run. The runner keeps
  them only in memory.
- The runner passes each event through the output filter before it saves
  or sends the event.
- The state file never holds a token or a secret value that the runner
  got. In a machine turn, it can hold a login of the runner user that the
  agent prints, as [Accepted risks](machine-login.md#accepted-risks) says.
- A gateway that a backend serves connects to no address that
  [Upstream addresses](upstream-addresses.md) refuses. Reason: a backend
  can let its users name the upstream of a login.
- No downloaded code runs before the runner checks the signed manifest.
  Agent processes cannot write the install folder of the releases.

## Data flows

1. **Turns.** The backend sends `turn`. The runner saves a turn record,
   starts the agent process, and streams its output as events. The
   backend confirms each stored event. The turn gets exactly one end.
2. **Model requests.** The agent program sends each model request to the
   gateway with the turn token. The gateway checks the token and asks the
   revocation store whether the token can start a request. It reads the
   real login from the login store, adds it, and streams the answer back.
   It reports each [lasting refusal](sidecar-stores.md#login-refusals) of
   the login by the provider to the login store.
   When a backend that serves the gateway gives it a usage sink, the
   gateway reports the provider usage of the answers of the
   [metered routes](model-usage.md#metered-routes) to that sink, for the
   logins that the sink meters. When the backend gives it
   [request hooks](request-hooks.md), the gateway asks them whether each
   model and Git request can start, and tells them how it ended. A
   machine turn sends its model requests to the provider with the machine
   login, with no gateway.
3. **Secret runs and backend tools.** The agent calls a tool of the
   runner server. The server asks the runner over a private socket. The
   runner sends `secret.request` or `tool.call` to the backend, and gets
   `secret.grant`, `secret.deny`, or `tool.result`.
4. **Git credentials.** Git in the agent process asks the runner for a
   GitHub token. The runner asks the sidecar with the turn token.
5. **Updates.** On Linux, the runner reads the signed manifest of its
   target and feature set from the feed. It checks the signature, then
   downloads and stages each changed part. It applies the release at its
   next start, or when it is idle.

## State

- The `runner.state_file` setting names the state file of the runner. A
  new state file starts a new stream.
- The state file holds the stream ID, the event counter, the unconfirmed
  events, and the turn records. For each thread, it holds the agent, the
  conversation reference, and the saved masked instructions. It also
  holds the revisions of the file reports.
- Command data can persist in saved instructions, identifiers, and fields
  of unconfirmed events. The state file holds no complete incoming command.
  [Trust boundaries](#trust-boundaries) gives its rule for credentials.
- Each save replaces the whole file atomically. A crash leaves either the
  old file or the new file.

## Settings and gates

The library takes its settings as one typed value. The `agent-runner run`
command reads the same settings from a TOML file. Each doc names its
settings with their TOML keys, such as `ports.enabled`.

| Gate | Kind | Default | Doc |
| --- | --- | --- | --- |
| `boat` | Cargo feature | Off | [Files and stats](files-and-stats.md#the-boat-feature) |
| `boat.restore_marker` | Setting | `/run/agent-runner/restore-ended` | [Files and stats](files-and-stats.md#the-boat-feature) |
| `org-skills` | Cargo feature | Off | [Optional reports](optional-reports.md#org-skills) |
| `live` | Developer Cargo feature for local builds | Off | [First-start measurement](../crates/runner-cli/README.md#first-start-measurement) |
| `agents.env_file` | Setting | Unset | [Agent setup](../crates/runner-agents/README.md#what-this-crate-does) |
| `agents.mcp_file` and `agents.mcp_entries` | Settings | Unset and empty | [Agent setup](../crates/runner-agents/README.md#what-this-crate-does) |
| `agents.machine_login` | Setting | Off | [Machine login](machine-login.md#the-setting) |
| `files.context_folder` | Setting | Off | [Files and stats](files-and-stats.md#the-context-folder) |
| `ports.enabled` | Setting | Off | [Optional reports](optional-reports.md#listening-ports) |
| `skills.enabled` | Setting | Off | [Optional reports](optional-reports.md#skills) |
| `update.enabled` | Setting | On | [Updates](updates.md#the-off-switch) |

- A Cargo feature changes the build. Each release feature set is
  a separate build, as [Updates](updates.md#releases) says.
- A runtime setting turns on code that each build holds. The `hello` of
  the runner announces each feature that changes the messages, as
  [Capabilities](protocol.md#capabilities) says.
- Adopter code fills the extension point: commands and events with their
  own prefix, a reporter, and a hook at each agent start. Reason: a
  backend then keeps its own features in its own crate (Decision 1).

## Platforms

The runner supports Linux first, and macOS for the core (Decision 8).

| Part | Linux | macOS |
| --- | --- | --- |
| Threads, turns, agents, backend tools | Yes | Yes |
| Approved secret commands | [With cgroup delegation](secrets.md#the-run) | Refused before execution |
| File reports, reads, diffs | Yes | Yes |
| File watches | inotify | FSEvents |
| Stats | cgroup v2, `/proc`, and `statvfs` | `sysctl` and `statvfs` |
| Live processes in an agent's process group | Group signal and `/proc` | Group signal |
| Listening ports | Yes | No |
| Self-update | Yes | No |
| Sidecar and receiver | Yes | Yes |

- Windows is not a supported platform.
- Platform traits hold the watches, the stats, the port scan, and the
  check for live processes in an agent's process group. Reason: each
  later platform then needs one new implementation.
- On macOS, `ports.enabled` and `update.enabled` have no effect. The
  `hello` then announces neither feature.

## Terms

- **Runner:** the `agent-runner` program, or a host program that embeds
  the runner library.
- **Backend:** the service that sends commands to a runner and stores its
  events, through the receiver.
- **Receiver:** the backend library of the protocol.
- **Connection:** one transport connection from its `hello` to its close.
- **Stream:** the numbered events of one state file. Its ID stays across
  reconnects and restarts.
- **Outbox:** the events of the stream that the backend has not
  confirmed.
- **Agent:** Claude or Codex.
- **Agent process:** one run of an agent program, for one turn.
- **Thread:** one agent conversation. The backend creates each thread,
  except a subagent thread. The runner creates a subagent thread as a
  read-only child of a thread.
- **Turn:** the work of an agent on one or more messages, from its start
  to its end.
- **Sidecar:** the credential sidecar. It holds the real logins.
- **Gateway:** the HTTP routes that take model requests with a turn
  token. The sidecar serves them, and a backend can serve them too.
- **Runner server:** the MCP server that the runner adds to each agent
  process. It serves secret runs and backend tools. For the
  `agent-runner` binary, its command is `agent-runner mcp`. A host program
  that embeds the runner names its own program and arguments for it.
- **Login:** a real credential: a Claude subscription token, an API key, a
  ChatGPT sign-in, or a GitHub login.
- **Login kind:** `token` for a subscription or a sign-in, or `api-key`,
  the gateway login kinds. `machine` is the kind of a machine turn.
- **Machine login:** the own login of the `claude` program on the runner
  machine. A machine turn uses it with no gateway and no turn token.
- **Turn token:** a signed token for one turn. The agent programs send it
  to the gateway in place of the login.
- **Runner token:** the bearer token of a runner on a WebSocket
  connection.
- **Root:** a folder that the runner reports. The first root is the
  repository.
- **Secret:** a named value that one approved run gets in its
  environment.
- **Run:** one command that the runner starts with secret values.
- **Backend tool:** a tool that the backend defines in `welcome`. The
  agents call it through the runner.
- **Extension:** commands and events of an adopter, with their own name
  prefix.
- **Release:** one signed version of the runner for one target and one
  feature set.
- **Feed:** the HTTPS address that serves the signed manifests and the
  parts of the releases.

## Decision numbers

A decision number, such as Decision 4, names a dated record of the change
that built this workspace. Its pull request keeps the record.
