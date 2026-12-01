# Agent runner extraction

Status: Active. On branch `calummoore/rust-agent-runner-normalization-93nr`, no pull request yet. The pull request that completes the work deletes this plan, as the `plans` skill says.

## Summary

The Conductive agent runner runs Claude Code and Codex agents in each
workspace sandbox. It lives in `Firna-AI/conductive`, at commit
`e3a55a956cc4ac78c3ceefcf4eb90dd2d3811292` (27 November 2026), in the crates
`cnd-runner` and `cnd-runner-interface`, the helper `runner/sdk-helper`, and
parts of `cnd-cli` and `cnd-credential`. It depends on the Cloudflare Worker
in these places: an outbound WebSocket to a Durable Object, the workspace
token, the model gateway, the secrets, the workspace tool calls, the Git
credential route, the attachment downloads through the sandbox provider,
and the R2 release host.

This change builds a standalone Rust workspace in this repository. It holds
a runner library and binary that run in a sandbox or on a user's own device,
a receiver library for any backend, and a credential sidecar. The runner
sends messages to agents, streams agent messages, runs many threads, runs
approved commands with secrets, reports CPU, memory, and disk stats, and
reports the files of the repository and of other configured folders. The
change does not edit Conductive. Conductive adopts the library in a
separate change.

Contract owners:

- [Architecture](../docs/architecture.md).
- [Runner protocol](../docs/protocol.md).
- [Credential sidecar](../docs/credential-sidecar.md).
- [Secrets](../docs/secrets.md).
- [Files and stats](../docs/files-and-stats.md).
- [Updates](../docs/updates.md).
- [Turns and agents](../docs/turns-and-agents.md).
- [Optional reports](../docs/optional-reports.md).
- [Refusals](../docs/refusals.md).

## Decisions

The user answered these items on 27 November 2026 in the brainstorm of this
workspace. The notes are in `.context/agent-runner-extraction/notes.md`.

- **Decision 2. How the library drives Claude and Codex: B.** Rust talks to
  the `claude` program through its stream-json input, output, and control
  messages, and to `codex app-server` through its JSON-RPC. There is no
  Node helper. Rejected: A, a ported Node helper, because each device then
  needs Node and two languages. Rejected: C, a native Rust agent loop on the
  `ai` repository, because it loses the Claude Code and Codex tools,
  skills, and subscription logins.
- **Decision 3. How the runner and the backend connect: B.** One protocol
  over a transport trait. The runner dials out over WebSocket by default.
  Stdio and a Unix socket let a desktop app embed or start the runner.
  Rejected: A, WebSocket only, because an app on the same device then needs
  a network socket. Rejected: C, HTTP batches and long polls, because of
  latency. Rejected: D, a listening runner, because it fails behind NAT in
  sandboxes.
- **Decision 4. What the credential sidecar does: A.** The runner takes a
  gateway URL and a turn token for each turn. A separate sidecar holds the
  real logins, refreshes OAuth tokens, and swaps the turn token for the
  login on each model request. A backend can host the same gateway.
  Rejected: B, a sidecar that only supplies the login, because the agent
  and its tools can then read the login. Deferred: C, policy in the
  sidecar, which can come later on top of A.
- **Decision 5. What secrets mean: B.** Approval-gated runs. A runner MCP
  tool asks the backend to approve. The runner then runs one command with
  the values in its environment and masks the values in its output.
  Rejected: A, secrets in the agent environment, because the agent and a
  prompt injection can read every value. Rejected: C, values from the
  sidecar, because B is simpler and C can come later.
- **Decision 6. What agent threads mean: B.** Many independent sessions,
  each a thread, plus subagent threads as read-only child threads with a
  parent thread ID. Rejected: A, sessions only, because a parent ID is
  costly to add later. Deferred: C, a fork of a thread from a past point.

### Decision 1. Which other runner features join

Status: answered. On 27 November 2026 the user chose F20 In, F29 In, and
F27 In behind a `boat` Cargo feature. The user also put every other
Boat-specific behaviour behind that feature. On 28 November 2026 the user
accepted the **Rec** column for every other row. The options check of 27
November 2026 added options D, E, and F, the rows F30 to F34, and the split
of F17. It also corrected the sources of F5, F9, F13, F19, F25, and F26.

Answer codes: **In** (core), **Opt** (a Cargo feature), **Run** (compiled
in, off by default, turned on by a runner setting, announced in `hello`),
**Ext** (out of the library, but the core gives an extension point that an
adopter fills), **Side** (the sidecar or the receiver owns it), **Out**.

| ID | Feature | Conductive source | Rec | Answer |
| --- | --- | --- | --- | --- |
| F1 | Outbox: numbered events, confirm, resend after a crash or a reconnect | `state/`, `link/` | In | In |
| F2 | Exactly one end per turn, turn records across a restart, Stop of pending and unknown turns | `engine/`, `state/turns.rs` | In | In |
| F3 | Steering: messages into a running turn, interrupt, model, effort, and fast-mode changes | `engine/input.rs`, `engine/routing.rs` | In | In |
| F4 | Session resume after a restart | `state/records.rs` | In | In |
| F5 | Output filter for turn tokens. Masking secret values is new work from Decision 5. | `filter/` | In | In |
| F6 | Event size limits and tool details in parts | `limits.rs`, `link/tool_detail.rs` | In | In |
| F7 | Protocol version and capability flags | `runner_handshake.rs` | In | In |
| F8 | Agent instructions saved per session, with caller text | `engine/instructions.rs` | In | In |
| F9 | Files attached to a message. In Conductive the Worker copies them in. Here the runner takes the bytes over the connection. Needs F18 or a set folder. | helper `attachments`, `docs/protocol/attachment-transfers.md` | In | In |
| F10 | Claude background-work wait and its note | `runner/background-work.md` | In | In |
| F11 | Claude dropped-answer continue | helper `claude-continue*` | In | In |
| F12 | Commit author per turn | `engine/provider.rs` | In | In |
| F13 | MCP servers per thread. New work: Conductive has two fixed servers. | helper `codex-mcp.ts`, `computer-mcp.ts` | In | In |
| F14 | Codex resume or fork after a login kind change. Without it, each later turn of such a thread fails. | `runner/codex-logins.md` | In | In |
| F15 | Files: tree, changes, read, diff, watches, for a list of roots | `repository/`, `watcher/`, `reports/` | In | In |
| F16 | Listening-port report | `ports/` | Run | Run |
| F17a | Skills of the repository: report, `skill.read`, and the Codex skill input | `skills/reporter.rs`, helper `skill-*` | Run | Run |
| F17b | Org skills: copy a skills repository and its trust policy | `skills/`, helper `skill-org.ts` | Opt | Opt |
| F18 | `.context/` folder setup | `repository/setup.rs` | Run | Run |
| F19 | GitHub credential helper for Git and `gh` | `cnd-credential` | Side, in the sidecar | Side, in the sidecar |
| F20 | Self-update | `cnd-cli/src/update/`, `runner_update/` | In | In |
| F21 | Repository move without a restart | `relocation.rs` | Ext | Ext |
| F22 | HTML file server | `file_server/` | Ext | Ext |
| F23 | Preview relay | `cnd-relay` | Ext | Ext |
| F24 | Services in systemd units | `cnd-services` | Ext | Ext |
| F25 | Terminal | `worker/terminal/` | Out | Out |
| F26 | Conductive message text, and the title and start events | `runner/agent-input.md`, `reports/` | Ext | Ext |
| F27 | Boat restore marker and re-watch | `runner/behavior.md` | In | In, `boat` feature |
| F28 | Out-of-memory unit settings | `conductive-runner.service` | Out, as a deployment doc | Out, as a deployment doc |
| F29 | First-start measure tool | helper `measure.ts` | In | In |
| F30 | Backend tool relay: tools that the backend defines reach the agent over the runner connection, with no backend token in the agent environment | `crates/cnd-tools/` | In | In |
| F31 | App notes: the backend tells a running agent about a change, with read receipts | `engine/notices.rs` | In | In |
| F32 | Changed files of each turn on `turn.completed`, with the omitted count and the unavailable mark | `repository/checkpoint.rs` | In | In |
| F33 | Receiver refusal markers for a too-large, invalid, or not-active event, and the report repair request | `docs/protocol/agent-runner.md` | In | In |
| F34 | Rollback of a release that never gets a `welcome` | `docs/protocol/sandbox-software.md` | In, with F20 | In, with F20 |

- **Severity:** High. **Effort:** Large.
- **Source:** Design.
- **Category:** Process.
- **Location:** None.
- **Background:** The Conductive runner does about 34 things that the task
  message does not name. Each one that joins adds code and tests. The rows
  are not independent: F9 needs a folder, F17a feeds the Codex input, and
  F14 follows from the two Codex login kinds.
- **Problem:** The open rows have no answer.
- **Impact if no action:** The milestones that hold open rows cannot start.
- **Root question:** Which part owns each runner behaviour: the runner core,
  an optional part, the sidecar or the receiver, an adopter's own code, or
  none?
- **Options:** For each row, one answer code:
  - **A. In.** The core. Effort: grows with the rows.
  - **B. Opt.** A Cargo feature. Each feature adds a build that F20 must
    publish. Effort: Small for each row.
  - **C. Out.** Effort: none.
  - **D. Run.** Compiled in, off by default, turned on by a setting, and
    announced in `hello`. One build for each target. A larger binary.
    Effort: Small for each row.
  - **E. Ext.** The core gets an extension point: commands and events with
    their own prefix, agreed in `hello`, a reporter trait, and a hook at
    agent start. Conductive keeps its own rows in its own crate. Effort:
    Medium, once.
  - **F. Side.** The sidecar or the receiver owns the row. Effort: Medium
    for F19.
- **Left out:** Every row In, because the Conductive-only rows tie the
  library to one backend.
- **Wider fix:** E. It covers each later feature that only an adopter
  needs.
- **Previous examples:** Conductive's `services` traffic already uses a
  separate prefixed transport, in `crates/cnd-runner/src/link/services.rs`.
- **Recommendation:** The **Rec** column. The first Rec column used only
  In, Opt, and Out. The options check moved F14 to In, F16, F17a, and F18 to
  Run, F19 to Side, and F21 to F24 and F26 to Ext. Ext applies only while
  Conductive adoption stays a goal. Otherwise those rows are Out.
- **Action:** Ask the user, because the user asked to choose this scope.
- **Answer:** The **Rec** column, 28 November 2026.

### Decision 7. Where updates come from, and how they are trusted

Status: answered. On 28 November 2026 the user chose D with H. The user
noted that the library can turn self-update off, so it is optional.

- **Severity:** High. **Effort:** Medium.
- **Source:** Design.
- **Category:** Security.
- **Location:** Conductive `crates/cnd-cli/src/update/`.
- **Background:** Conductive checks a fixed manifest URL at each start and
  every 10 minutes. The manifest gives only the SHA-256 of the program. A
  root service runs the downloaded program with `--version` and
  `update parts` to learn the other parts. So whoever controls the feed runs
  code as root within 10 minutes. Conductive put off a release signature
  until a key other than the deploy token can write releases. A
  configurable feed makes that condition true.
- **Problem:** Here the feed URL is a setting, on users' devices. A digest
  in the manifest proves only that a download matches the manifest. Cargo
  features also make each builder publish its own builds.
- **Impact if no action:** Whoever controls the feed, or a wrong URL
  setting, can install code on each runner.
- **Root question:** Who chooses the release that a runner installs, and
  what proves, before any downloaded code runs, that the builder of that
  build signed it?
- **Options:**
  - **A.** A configurable HTTPS manifest with SHA-256 per part, as in
    Conductive. Effort: Small.
  - **B.** A, plus an Ed25519 signature on the manifest, checked against a
    public key in the build or the config. A config writer can then install
    code. Effort: Medium.
  - **D.** B, narrowed. Only the build holds the keys, as a short list for
    rotation. The signed manifest names the version, the protocol version,
    the target, the feature set, and the digest of each part. The runner
    checks it before it runs any download. It refuses a lower version or
    another feature set. A lost key leaves runners stuck until a reinstall.
    Effort: Medium.
  - **E.** D, and the backend picks the release through `update.check`. The
    runner then stays compatible with its backend, and the backend can roll
    out in stages. A backend that never offers a release keeps old runners.
    Effort: Medium.
  - **F.** TUF metadata, for example with the `tough` crate: role keys,
    signed expiry, and checks against rollback and freeze attacks. A CI job
    must sign again before each expiry. Effort: Large.
  - **G.** Keyless build provenance with GitHub artifact attestations. This
    ties releases to GitHub Actions and Sigstore. Effort: Large.
  - **H.** An off switch: self-update stays for standalone installs, and a
    host that ships the runner, such as a desktop app or an image, turns it
    off. Combine it with any option above. Effort: Small.
- **Left out:**
  - C, no self-update, because it breaks the F20 answer. H keeps its
    benefit.
  - GitHub Releases as the only source, because it is a feed, not a proof.
  - TLS pinning of the feed host, because D is better on every point.
  - A digest from the backend alone, because the backend then decides the
    code, not the builder.
- **Wider fix:** F. It also holds after a leaked key or a replayed old
  manifest.
- **Previous examples:** Conductive `crates/cnd-cli/src/update/`, and
  Conductive `docs/protocol/sandbox-software.md` on the deferred signature.
- **Recommendation:** D with H. The first recommendation was B. A key in the
  config lets whoever writes the config install code. F is wider, but its
  re-signing duty is not yet worth the cost.
- **Action:** Ask the user, because this chooses the trust model of code
  that runs on users' devices.

### Decision 8. Which platforms the runner supports

Status: answered. The options check of 27 November 2026 found this gap. On
28 November 2026 the user chose B: Linux first, and macOS for the core.

- **Severity:** High. **Effort:** Medium.
- **Source:** Design.
- **Category:** Process.
- **Location:** None.
- **Background:** The task message says the runner runs in a sandbox or on
  a user's own device. Conductive runs only on Linux. Its file watches use
  inotify, its port scan reads `/proc/net`, and its updater uses root and
  systemd. The stats design reads cgroup v2 and `/proc`.
- **Problem:** A user's own device is often a Mac. The plan names no
  platform.
- **Impact if no action:** Milestones 12, 13, 14, and 15 can build
  Linux-only code that a Mac cannot run.
- **Root question:** On which operating systems must the runner work?
- **Options:**
  - **A.** Linux only. A Mac user runs it in a container or a VM. Effort:
    Small.
  - **B.** Linux first, and macOS for the core: turns, threads, files with
    FSEvents watches, and stats from `sysctl` and `statvfs`. The port
    report and the updater stay Linux-only at first. Effort: Medium.
  - **C.** Linux and macOS for every feature, and Windows later. Effort:
    Large.
- **Left out:** Windows now, because neither agent program is a first
  target there, and no user asked for it.
- **Wider fix:** B. Platform traits for watches, stats, and ports keep each
  later platform to one new implementation.
- **Previous examples:** None found.
- **Recommendation:** B. It meets "the user's own device" for the main
  features, and it keeps the first release small.
- **Action:** Ask the user, because the task message does not name the
  platforms.

### Decision 9. How a turn token stops working after its turn

Status: option B chosen on 30 November 2026. The Milestone 1 docs
implementor found this gap on 28 November 2026.

- **Severity:** High. **Effort:** Medium.
- **Source:** Implementation.
- **Category:** Security.
- **Location:** `docs/credential-sidecar.md`, under "Accepted risks".
- **Background:** The backend signs each turn token with an expiry. The
  sidecar checks the signature, the expiry, the agent, and the login. It
  does not call the backend. A Claude turn can wait up to 30 days for
  background work. Conductive's gateway refuses the token of a turn that
  ended.
- **Problem:** The sidecar cannot tell that a turn ended. A copy of a
  token works until its expiry. Long background waits push backends to
  long expiries.
- **Impact if no action:** A process that copies a turn token, such as a
  tool of a prompt injection, can use the real login for days after its
  turn.
- **Root question:** How does a turn token stop working when its turn
  ends?
- **Options:**
  - **A.** Accept the risk, and document it. Effort: Small.
  - **B.** At each turn end, the runner calls a revoke route of the
    sidecar with that token. The sidecar keeps a deny list until each
    expiry. A revoke can only remove access. A lost call leaves the risk
    of A. Effort: Medium.
  - **C.** Short expiries, such as 1 hour, and a `credential.renew`
    command that gives a running turn a new token. The runner rewrites the
    profile files of the agent. A backend that is offline ends long turns.
    Effort: Medium.
  - **D.** The sidecar asks the backend about each token, with a short
    cache. The sidecar then needs the backend online. Effort: Medium.
- **Left out:** None.
- **Wider fix:** C. A token then never outlives its turn by more than one
  short expiry, whatever the runner does.
- **Previous examples:** Conductive `docs/protocol/model-gateway.md`, "The
  turn token".
- **Recommendation:** B. It closes the gap in the normal case with no new
  backend duty. C can come later on top of B.
- **Decision:** B. Revoke a token at turn end and retain the deny-list
  entry until expiry.

### Decisions of 1 December 2026

On 1 December 2026 the user chose the recommended option of each open item
of the Milestone 18 review. The follow-up item of each one under
`plans/follow-ups/` holds its options; the item goes in the commit that
applies it.

| Item | Answer |
| --- | --- |
| 30. Stops for unknown turns fill the queue | B: Stops for running and pending turns stay on the fast path and never queue; a Stop that creates a record counts against the ordinary budget |
| 31. Revocation skips some gateways | D with E: check the revoke URL at turn admission against the agent URL rule, refuse the turn when it fails, and check `gitCredentialUrl` the same way |
| 32. Pruning refuses unrelated tokens | D: prune a revoked token only after a configurable margin past its expiry |
| 33. macOS secret runs leave processes behind | B: approved runs return a tool error on macOS before any secret reaches a process |
| 34. Containment tests pass without cleanup | A with B: `#[ignore]` with a reason, and a delegated CI step that runs them |
| 35. Held app notes take the whole budget | B: app notes get their own bounded allowance |
| 36. Test stores never reload their state | B: `MemoryStore` keeps `RunnerState` as JSON |

### Decisions of 30 November 2026

On 30 November 2026 the user chose the recommended option of every open
item, and asked to follow the Conductive examples where possible. The
follow-up item of each one under `plans/follow-ups/` holds its options;
the item goes in the commit that applies it.

| Item | Answer | Conductive example to follow |
| --- | --- | --- |
| 29. Keep turn tokens and the gateway | A, keep the sidecar gateway | Decision 120 and `docs/protocol/model-gateway.md` |
| 9. A turn token works after its turn | B, revoke at each turn end; the sidecar keeps a deny list until expiry | The gateway refuses the token of an ended turn, `docs/protocol/model-gateway.md` "The turn token" |
| 10. A withheld event blocks later events | E, swap it for `runner.warning` `event_withheld` at the same number | The `event_too_large` swap, and refusal markers |
| 11. Repairs end only on matching replies | D, a stored complete report of a kind ends its repair | `docs/protocol/lost-workspace-updates.md` |
| 12. A lower backend cursor traps reconnects | B, a fresh stream that carries the unconfirmed events | None |
| 13. Stdio cannot rotate the stream | A, save the stream, exit with a restart code, keyed on `shutdown_on_eof` | None |
| 14. Short MCP values become secrets | D, register MCP values of 8 or more characters | The token-run rule of `crates/cnd-runner/src/filter/` |
| 15. Ended turn records grow for ever | D with E | `crates/cnd-runner/src/state/store.rs`, which retires a turn when a confirm covers its end event |
| 16. A stalled save buffers commands | B, a command budget with room kept for Stop | None |
| 17. Repeated ports and skills | D, keep the first of each key in the budget step | `crates/cnd-runner/src/skills/prepare.rs` |
| 18. No mutation pass | D, one scoped audit, with a test for each survivor | None |
| 19. Stopped turns send no file list | B, one rule in `docs/files-and-stats.md` | None |
| 20. Two `Authorization` headers | A, the rule in `docs/protocol.md` and a test | None |
| 21. Agents can write update status | A, host isolation, already in `docs/deployment.md` | None |
| 23. Approved commands leave processes | B, one operating-system process scope per run | `crates/cnd-services`, which owns a cgroup for each service |
| 24. Declined capability commands | D, commands need acceptance; a declined refresh gets `command_unavailable` | The runner's answer to `skill.read` and `update.check` |
| 25. Large opaque integers | B, check the safe range where a `JsonObject` is built or decoded | `crates/cnd-runner/src/json/codec.rs` |

Item 22 closed earlier: finding 446 wrote its option A into
`docs/updates.md`.

- **Tool replies at zero budget, A.** The user chose to exempt
  `tool.result`, `secret.grant`, and `secret.deny`. Each answers a request
  the runner started, so its open requests bound those replies.
- **Older unsafe opaque integers, A.** The user chose strict loading.
  The runner and receiver have never been released, so no state file or
  receipt store outside this branch needs a migration for those values.

### Decisions of 29 November 2026

The user answered three review items on 29 November 2026:

- **Lone surrogates from the backend: B.** The runner repairs each lone
  surrogate escape in a backend frame to U+FFFD before it decodes the
  frame, with the helper that agents already use. Rejected: A, a strict
  decode, because one cut emoji would fail a user's turn, or block every
  connection when it sits in a tool description. Rejected: C, repair of
  free text only, because it needs a rule for each field and guards only
  against two IDs that differ by a lone surrogate.
- **Accept-any TLS verifiers: C.** A workspace `clippy.toml` disallows the
  rustls `dangerous` builders and the reqwest `danger_accept_invalid_*`
  methods. Rejected: no check.
- **A waiting app note: E.** A note never starts a reply of its own. Core
  keeps a turn open only for a waiting user message, at an interrupt and at
  the end of a reply. A driver holds a note that comes while no reply runs,
  sends it with the next user input, and returns it unconsumed at close.
  Rejected: C, which still gives a reply to a note that comes between the
  end of a reply and its idle event. Rejected: D, an extra reply for each
  such note.

## Design

### Stream recovery and resend guards

- My call, 30 November 2026: Carry report revisions through a lower cursor
  rotation so that later full reports follow any carried revisions. Keep
  child start context through end confirmation so a fresh stream can announce
  children before sending their pending output and ends.
- My call, 30 November 2026: Use exit code `75` for a host restart. This
  gives the saved stream a result distinct from a clean shutdown or failure.
- My call, 30 November 2026: Add guard numbers to the state file in fields
  that the previous release can ignore during rollback. Recover missing guard
  numbers from the outbox of older files. Keep covered identities in memory
  while commands already received for them finish processing.
- My call, 30 November 2026: Use separate thread locks for turn ends and
  note receipts so Stop can bypass a stalled note. A cumulative duplicate
  confirmation waits for the commands already admitted on the connection.
  Reserve budget before acquiring these locks so the receiver can still read
  grants while a sender waits. A refused send returns its reserved slot.

### Crates

My call, 27 November 2026: one Cargo workspace with small crates, as in the
`sandbox` and `ai` repositories. Names stay product-neutral. Reason: each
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
| `runner-cli` | The `agent-runner` binary: `run`, `mcp`, `update`, `measure`, `git-credential`. |
| `xtask` | The gate: format, lint, tests, file length, smoke test. |

The dependency direction: `runner-cli -> runner-core -> runner-protocol`,
`runner-receiver -> runner-transport -> runner-protocol`. The receiver never
depends on `runner-core`.

### Protocol

- My calls, 30 November 2026. Use `CapabilityNotAccepted` for a command
  that requires a capability absent from `welcome`. The same error covers
  an unoffered capability. Offer 32 command slots across connections, as
  the first inbox did. The runner advertises free slots in `hello`, and
  `welcome` echoes the offer to activate connection-local grants. This
  preserves the handshake directions and lets older peers connect. Close
  a connection that exceeds its allowance to keep the queue bounded.

- One JSON message per frame. `hello` from the runner carries the protocol
  version, capabilities, the runner ID, and the process-start ID.
  `welcome` from the backend accepts the version and the capabilities.
- The runner numbers each event in one stream. The backend confirms the
  highest event number that it stored. The runner resends each unconfirmed
  event after a reconnect. The backend drops a duplicate.
- Commands: `turn`, `message`, `interrupt`, `stop`, `settings` (model,
  effort, fast mode), `notice`, `attachment.put`, `files.read`, `files.diff`,
  `report.refresh`, `stats.read`, `secret.grant`, `secret.deny`,
  `tool.result`, `update.check`.
- Events: `turn.started`, `turn.completed`, `turn.failed`, `assistant.delta`,
  `assistant.completed`, `turn.thinking`, `tool.updated`,
  `tool.detail.part`, `thread.started`, `files.snapshot`, `files.changed`,
  `files.unavailable`, `stats.updated`, `secret.request`, `tool.call`,
  `notice.read`, `runner.ready`, `runner.warning`.
- `turn.completed` lists the files that the turn changed, with the omitted
  count and the unavailable mark (F32).
- The receiver stores a refusal marker for a too-large, invalid, or
  not-active event, and confirms it, so one bad event never blocks the
  stream (F33).
- Extension traffic uses its own name prefix, agreed in `hello`, and never
  enters the chat events (Decision 1, option E).
- Each event and command names its thread. A subagent thread names its
  parent thread. A backend sends no command to a subagent thread.
- Each turn command carries the gateway URL and the turn token of its agent.
  No command carries a real login.
- My call: the backend creates thread IDs and turn IDs, as the Conductive
  Worker does. Reason: the backend owns the order of user input.
- My call, 28 November 2026: keep both `interrupt` and `stop`. `interrupt`
  ends the current reply, and waiting messages then run. `stop` ends the
  turn. Reason: Conductive has only Stop, but a steered turn holds several
  replies, and a user can want to cut one reply only.
- My call, 28 November 2026: the runner always sends full tool details in
  parts, with a cap of 4 MiB for each detail. The cut keeps a prefix and
  gives `omittedDetailBytes`. Reason: the state file is rewritten at each
  save, so an unbounded detail in the outbox is costly. The 64 KiB cut of
  Conductive is not kept.
- My call, 28 November 2026: turn and agent behaviour moves from
  `docs/protocol.md` to `docs/turns-and-agents.md`. Ports, skills, and org
  skills move from `docs/files-and-stats.md` to `docs/optional-reports.md`.
  Reason: both docs passed the length target of the `documentation` skill.
  The thread rules also move to `docs/turns-and-agents.md`, and the
  receiver refusal rules move to `docs/refusals.md`, for the same reason.
- My call, 28 November 2026: `docs/protocol.md` and `docs/files-and-stats.md`
  stay a little over 250 lines. Reason: most of the extra lines are tables,
  and another split adds pages with no gain for the reader.
- My call, 28 November 2026: a `welcome` with an invalid backend tool name
  keeps the connection. The runner drops that tool and sends
  `runner.warning`. Reason: one bad name must not block every command.
- Milestone 4 call, 28 November 2026: the WebSocket client and server use
  `tokio-websockets` with Rustls. Reason: `tungstenite` 0.30 traces the raw
  upgrade request, with its `Authorization` header.
- My call, 28 November 2026: after a `welcome` whose `confirmedThrough` is
  above its last event, the runner starts a new stream, closes the
  connection, and connects again with a fresh `hello`. Reason: the
  receiver already needs a fresh `hello` for a new stream.
- My call, 28 November 2026: a full report that answers `report.refresh`
  carries an optional `refreshCommandId`. Reason: the receiver can then
  match a repair to its request with no guess from revisions. A new
  optional field needs no new protocol version.

### Agent drivers

- Claude: start `claude` with `--input-format stream-json` and
  `--output-format stream-json`. Send control requests for initialize,
  interrupt, model, and flag settings. Write the gateway URL and the turn
  token to a private profile folder, as Conductive does.
- Codex: start `codex app-server` and speak its JSON-RPC. Use the generated
  JSON schema of the pinned version for the Rust types.
- Both drivers forward subagent events as child threads.
- My call: the library pins the version of each program that it supports,
  and the docs name how to check a new version. Reason: the control
  messages of `claude` have little public documentation.

- Driver calls, 28 November 2026:
  - An explicit path and an exact version pin determine each offer.
    The runner can verify a newly supported provider protocol before
    advertising it.
  - Each process serializes provider frames and controls in one task.
    This keeps in-flight requests correlated with notices and turn output.
  - The locked state location owns private agent storage. Per-process
    files can be removed at exit, and transcripts survive later turns.
  - Claude arms its background deadline with a monotonic clock. A
    running reply finishes before an expired wait limit takes effect.
  - Codex uses one shared conversation store for both login kinds. The
    provider check can resume or fork a conversation without the old login.
- On 28 November 2026 the user approved the two small core prerequisites
  on the driver branch. The runner warns and falls back to Git settings
  for a malformed author. It reports a second Claude drop as
  `answer_dropped`.
- On 28 November 2026 the user approved an interrupt receipt that lists
  the message IDs still queued in the agent. The core waits for replies
  to those IDs. Codex reports an empty queue.
- My call, 28 November 2026: Claude's result supplies the final list of
  answered inputs. It covers tool-only replies and messages consumed
  between tool rounds. Keep new messages in the core's queue until the
  first Claude reply starts, so an early interrupt only aborts the initial
  input. At close, the session returns completed text that the core has
  yet to save, so the terminal event follows the completed reply.

### Credential sidecar

- My call: the sidecar runs outside the trust boundary of the agents, in
  another container, another user, or another host. Reason: a process of
  the agent user can read the files of that user.
- My call: the backend signs each turn token with an Ed25519 key. The
  sidecar checks the signature, the expiry, the agent, and the login ID.
  Reason: the sidecar then needs no call to the backend for each request.
- A Milestone 10 TODO checks which token prefixes `claude` and `codex` need,
  as Conductive passes a token with the prefix of the real login kind.
- My call, 28 November 2026: the operator provisions private TOML settings
  and one locked JSON file per OAuth login. Each rotation saves both
  credentials before new requests can use the grant. The refresh job
  finishes even if the request that started it disconnects.
- My call, 28 November 2026: validate each bounded upload before forwarding
  it. Pass the original bytes and stream the provider's answer. An omitted Codex
  `background` field uses the provider's foreground default.
- My call, 28 November 2026: use signed claims backed by protocol types
  and the same codec for issuance and verification. Model and Git
  requests meet at the authorization point for a future revoke check.
- My call, 28 November 2026: set ChatGPT routing from the configured
  account's authenticated metadata. Provider destinations use HTTPS.
  Custom endpoints hold their own origin, and numeric loopback supports
  local test upstreams. The HTTP client follows no redirects.
- My call, 28 November 2026: use `POST /v1/git/credential` with the turn
  bearer and respond with a JSON token. Use HTTP 204 for a token without a
  GitHub login claim. The helper uses the runner server's process key.
- The Git helper uses the same socket client as the runner server tools.
  The driver gets ordered Git settings from `AgentStart` for turns with
  a Git credential URL. The helper command uses the configured runner
  executable.
- My call, 28 November 2026: hold the authenticated session's work guard
  through the Git credential reply. Closing the turn cancels the lookup
  or socket write before publishing the terminal event.
- My call, 30 November 2026: send revocation to the configured model
  gateway origin before the terminal event. Bound the wait to two
  seconds. Persist SHA-256 digests and expiries in the sidecar so revoked
  tokens stay revoked across restarts.
- My call, 1 December 2026. Use `invalid_command` for an unusable turn
  URL so the backend can handle it as an existing admission failure.
- My call, 1 December 2026. Parse turn gateway URLs in `runner-protocol`
  so the drivers and both gateway clients use the same origin. Check the
  normalized URL against the HTTP client’s URI parser. Drop URL fragments
  when parsing because HTTP requests omit them.
- My call, 1 December 2026. Apply the URL syntax rule in core for every
  driver. The configured revoker owns the route suffix check.
- My call, 1 December 2026. Configure `revocation_retention_seconds` in
  the sidecar TOML alongside `revocations_file`. Prune at the end of that
  margin so the cutoff is at or before the time after a correction of the
  same size. Preserve saved cutoffs across upgrades.

### Secrets

- The `agent-runner mcp` command is a stdio MCP server for each agent
  process. It talks to the runner over a private Unix socket. It holds no
  backend token.
- It serves `run_with_secrets` and the tools that the backend defines in
  `welcome` (F30). A backend tool call goes out as `tool.call`, and the
  answer comes back as `tool.result`.
- Its `run_with_secrets` tool sends `secret.request` with the names, the
  command, and the thread. The backend answers `secret.grant` with the
  values, or `secret.deny`.
- The runner runs one command with the values in its environment. It adds
  the values to the output filter, and returns the masked output.
- The state file never holds a value.
- My call, 28 November 2026. Use one owner-only Unix socket per runner
  and a random key per process. Store the tools of its starting `welcome`
  with the key. A reconnect can answer an existing call.
- My call, 28 November 2026. The driver records the agent environment
  at startup. That fixes the environment used for each approval. A fresh
  shell process group lets turn closure signal the shell and its children.
- My call, 28 November 2026. Refuse a secret command if the output filter
  would change its text. The backend must see the exact text that can run.
  Use the requested names to select values from a grant.
- My call, 28 November 2026. Return the secret result fields as JSON text
  in MCP content. Use `expired` when the turn closes during a wait, and
  `denied` when a grant lacks a usable value.
- My call, 28 November 2026. Expose typed answer methods on `CommandSender`.
  The backend supplies command IDs so it can retry an answer with the same ID.
- My call, 28 November 2026. Signal Stop directly for an already tracked
  turn. A short masking value can match part of an identifier that the
  runner admitted before the grant.
- My call, 28 November 2026. Use an unconstrained object schema when
  masking would change a backend tool's input schema. The tool stays
  discoverable and the backend still receives arguments for validation.
- My call, 30 November 2026. Enroll each approved Linux shell into its
  delegated cgroup before execution. A separate watchdog uses the
  runner's lifetime descriptor to clean up after a crash. On macOS the
  watchdog leads the dedicated process group.

### Files and stats

- My call: the runner reports a list of roots. The first root is the
  repository. Git data applies only when a root is a Git work tree.
- My call: stats read cgroup v2 limits first, then `/proc` and `statvfs`.
  The runner sends `stats.updated` on a configurable interval and on
  `stats.read`. Reason: in a sandbox the cgroup limit is the real limit.
- Milestone 12 call, 28 November 2026: read Git locally through libgit2 and
  compare private Git trees for turn checkpoints. The private trees capture
  the bytes and modes that existed at each turn boundary.
- Milestone 12 call, 28 November 2026: serialize native watch updates with
  explicit file captures. Core owns delta revisions and reply delivery.
  Watch errors trigger periodic scans and attempts to restore the native
  watch. Watch events for the runner's state files stay out of this queue.
- Milestone 12 call, 28 November 2026: apply an explicit diff base before
  consulting the root default. Core masks captured file bytes before wire
  encoding. Attachment operations wait only within their own thread,
  with Stop able to cancel a pending lookup.
- Milestone 12 call, 28 November 2026: include file commands in the
  self-update idle check. A swap waits for attachment work and replies
  owed to the active connection. The runner can start a new watch feed
  after an unsuccessful swap.
- Milestone 12 call, 28 November 2026: render Git patches from confined
  captures. Resolve directory links for the Git lookup and keep the
  requested path in the reply. Reserve a running turn's waiting message
  before attachment work so Idle and Interrupt can account for it.
- Milestone 12 call, 28 November 2026: publish each attachment and its
  thread metadata with one directory rename. The destination uses the
  attachment ID, so the first thread to store an ID owns that path.
- Milestone 13 call, 28 November 2026: use cgroup leaf counters and the
  tightest visible ancestor limits. Fall back per measure and report
  `cgroup` if any measure comes from the hierarchy. Reason: a process can
  inherit limits and have only some controllers enabled.
- Milestone 13 call, 28 November 2026: compute CPU use from matching
  counters. Use monotonic time with cgroup counters. Include steal time
  only in elapsed host CPU time. Use user and system counters at a
  cgroup root where available. Return null if a delta has no valid
  baseline.
- Milestone 13 call, 28 November 2026: use Mach host counters for macOS
  CPU use and estimate available memory from free and inactive pages.
  Use `sysctl` for hardware capacity. Reason: the usage counters come
  from a different Darwin interface than the hardware capacity.
- Milestone 13 call, 28 November 2026: the welcomed connection owns the
  timer, and the report queue handles one timed sample at a time.
  Disconnect also releases any active timed read from the queue.
  Reason: timed work must finish with its connection.
- Milestone 14 call, 28 November 2026: track port observations by socket
  identity. The report retains matching port numbers while the cutoff
  decision stays open.
- Milestone 14 call, 28 November 2026: run skill discovery in an isolated
  app-server process and use workspace files as its fallback. Organization
  skills use individual provider copies. Each turn retains its copy so a
  later update can replace the current inventory while the turn runs.
  Linked discovery inputs trigger refreshes. Markdown code spans are
  excluded before the runner resolves slash invocations.

### Provider features

- The `boat` Cargo feature holds the restore marker poll and the re-watch.
  The marker path is `boat.restore_marker` and defaults to
  `/run/agent-runner/restore-ended`. Reason: the user put Boat behaviour
  behind a feature on 27 November 2026.
- My call: the env file `/run/ascii-secrets/env.sh` is not Boat-only. The
  Worker writes it on E2B too, and the launcher reads it, not the runner. So
  the runner takes an optional env file setting, with no default. Reason:
  the options check found it on both providers.
- My call: one generic reader takes MCP server entries from a JSON file in
  the `mcpServers` shape, such as `~/.claude.json`. It serves the computer
  tools of both providers, so no `e2b` feature is needed. Reason: Conductive
  reads both entries with one reader.
- Milestone 16 call, 28 November 2026: mark the Codex working directory
  and its ancestors untrusted for project configuration. A session flag
  merges the reserved server table with the project table, which leaves
  project-supplied fields in place. The private Codex home holds the
  runner's entry. Codex still discovers `AGENTS.md`.

### Agent programs

- My call: the runner does not bundle the `claude` and `codex` programs.
  Settings give their paths, and the runner checks each version against its
  supported range at start. The update manifest can list them as optional
  parts. Reason: Conductive ships them inside its Node helper part, which
  Decision 2 removes.
- My call: the updater never replaces the sidecar. Reason: the sidecar runs
  outside the trust boundary of the agents, under another owner.
- Milestone 16 call, 28 November 2026: expose `measure` in `live` builds
  only. Start the selected pinned program in a temporary workspace and
  send one prompt directly to its provider. Read the developer login
  from a file or pipe. Record the operator's resume and placement labels
  with the time from CLI entry to the first text. Reason: the sample
  isolates agent startup from the runner, gateway, and project hooks.

### Linux self-update

- My call, 28 November 2026: the builder embeds a short Ed25519 key list at
  compile time. An empty list leaves the updater unavailable. Reason: the
  release signer chooses trusted code without a runtime key override.
- My call, 28 November 2026: the owner-controlled install root uses versioned
  directories and one atomic `current` symlink. The owner copies staged
  bytes into a private directory and verifies them there. Reason: staging
  can change during apply and a crash must leave a complete release active.
- My call, 28 November 2026: an install-owner control copy handles rollback
  before dispatching to a newer confirmed build's verifier. Reason: recovery
  must work after an exec failure and apply must follow key rotation. The
  supervisor marks an actual launch with `update apply --startup`. Reason:
  repeated manual activation leaves the first startup attempt available.
  A disabled verifier leaves the active release available for startup.
- My call, 28 November 2026: the runner persists the accepted protocol list
  with the receipt for its trial in a separate status directory. Reason:
  verification treats staging as untrusted and needs the last protocol list.
  A check can inspect the manifest before the first `welcome` and stage it
  after the backend confirms its supported versions.
- My call, 28 November 2026: the core waits for admitted commands and active
  turns to finish before attempting an idle swap. It polls for staging after
  the idle interval so a separate `update check` can trigger the swap.
  A new `welcome` blocks activation until its accepted versions are saved.
  The idle swap needs a reconnectable transport. Inherited stdio applies its
  staged release at the next host start.
- My call, 28 November 2026: update commands use a separate ordered queue and
  count toward idle work. Reason: reports continue during part downloads.
  Timed stats samples preserve the idle timer because they run without a
  backend command.

## Milestone 1: Documentation and protocol

Depends on: none

Write the docs that state the requirements and the decisions above.

- [x] Write `docs/architecture.md`: the crates, the dependency direction,
      the trust boundaries, and the terms.
- [x] Write `docs/protocol.md`: the handshake, the versions, the
      capabilities, the outbox, the commands, the events, the threads, and
      the limits.
- [x] Write `docs/credential-sidecar.md`: the turn token, its signature,
      the gateway routes, and the accepted risks.
- [x] Write `docs/secrets.md`: the request, the approval, the run, and the
      filter.
- [x] Write `docs/files-and-stats.md`: the roots, the reports, the limits,
      and the stats.
- [x] Write `docs/updates.md`: the signed manifest, the keys of the build,
      the refusals, rollback, and the off switch (Decision 7).
- [x] Write the supported platforms in `docs/architecture.md`: Linux, and
      macOS for the core (Decision 8).
- [x] Write `README.md` with the purpose, the crates, and a Provenance
      section with the Conductive source commit.

## Milestone 2: Workspace and gate

Depends on: 1

- [x] Create the Cargo workspace, `rust-toolchain.toml`, and empty crates
      with a `README.md` each.
- [x] Add `xtask` with `check`, `rust-file-length-lint`, and `smoke-test`,
      as in the `sandbox` repository.
- [x] Add CI that runs `cargo xtask check`.
- [x] Write `AGENTS.md` with the commands, the repository rules, and the
      review focus.

## Milestone 3: Protocol types

Depends on: 2

- [x] Define the wire types, the version, and the capabilities in
      `runner-protocol`.
- [x] Define the event envelope, its limits, and tool details in parts
      (F6).
- [x] Add snapshot tests for each message.

## Milestone 4: Transports

Depends on: 3

- [x] Define the transport trait in `runner-transport`.
- [x] Add the WebSocket client and server, with bearer auth and reconnect.
- [x] Add stdio and Unix socket transports.

## Milestone 5: Receiver

Depends on: 4

- [x] Accept a connection, check `hello`, and send `welcome` (F7).
- [x] Confirm stored events, drop duplicates, and keep the cursor through a
      storage trait (F1).
- [x] Store and confirm refusal markers (F33).
- [x] Give typed events and a command sender to the backend.
- [x] Add an in-memory example backend.

## Milestone 6: Runner core with a fake agent

Depends on: 5

- [x] Add the optional `refreshCommandId` to full reports in
      `runner-protocol` and the docs, and match repairs by it in
      `runner-receiver`.
- [x] Rotate the stream after a stale `welcome`, and connect again with a
      fresh `hello`.
- [x] Add the state file and the outbox, with atomic saves (F1).
- [x] Add threads and turns: one end per turn, records across a restart,
      Stop of pending and unknown turns (F2), and resume (F4).
- [x] Add the agent driver trait and a fake driver for tests.
- [x] Add the output filter for turn tokens and secret values (F5).
- [x] Add app notes and their read receipts (F31).
- [x] Add the extension point for the Ext rows: prefixed commands and
      events agreed in `hello`, a reporter trait, and a hook at agent start
      (Decision 1 E).
- [x] Add `agent-runner run` in `runner-cli`.
- [x] Add an end-to-end test with the receiver and the fake driver.

## Milestone 7: Claude turns

Depends on: 6

- [x] Warn once and run with Git defaults when the turn's author is malformed.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Start `claude` with stream-json and the private profile folder.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Map Claude output to events, with text joined across frames.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Send the instructions (F8), attachments (F9), commit author (F12), and
      MCP servers (F13).
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Map the effort, the fast mode, and the prompt cache setting.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Write the `runner-agents` README section that says how to check a new
      version of `claude` or `codex`.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.

## Milestone 8: Claude steering and long turns

Depends on: 7

- [x] Map a repeated Claude drop to the core's `answer_dropped` failure.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Add messages into a running turn, interrupt, and settings changes
      (F3).
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Add the background-work wait and its note (F10).
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Add the dropped-answer continue (F11).
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Forward subagent events as child threads.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.

## Milestone 9: Codex turns

Depends on: 6

- [x] Start `codex app-server` and generate types from its JSON schema.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Add the API key login request and the ChatGPT temporary login file.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Map threads, turns, the service tier, the instructions, and the MCP
      servers.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Add steering (F3) and subagent child threads.
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.
- [x] Add the resume or fork after a login kind change (F14).
      Branch: `calummoore/agents-claude-and-codex-drivers-6fnj`.

## Milestone 10: Credential sidecar

Depends on: 6

- [x] Check the token prefixes that `claude` and `codex` need. Branch:
      `calummoore/sidecar-credential-gateway-knml`.
- [x] Check the signature, the expiry, the agent, and the login of each
      turn token. Branch: `calummoore/sidecar-credential-gateway-knml`.
- [x] Proxy Anthropic and OpenAI requests with the real login. Branch:
      `calummoore/sidecar-credential-gateway-knml`.
- [x] Refresh the Claude and ChatGPT OAuth tokens. Branch:
      `calummoore/sidecar-credential-gateway-knml`.
- [x] Document how logins and their first sign-in reach the sidecar, in
      `docs/credential-sidecar.md`. Branch:
      `calummoore/sidecar-credential-gateway-knml`.
- [x] Add the token revoke that Decision 9 chooses. Branch:
      `calummoore/sidecar-credential-gateway-knml`.
- [x] Add the GitHub credential helper, in the sidecar (F19 Side). Branch:
      `calummoore/sidecar-credential-gateway-knml`.

## Milestone 11: Secrets

Depends on: 6

- [x] Add `agent-runner mcp` and its private socket to the runner.
      Branch: `calummoore/secrets-approved-runs-and-backend-tools-f56z`.
- [x] Add `secret.request`, `secret.grant`, and `secret.deny`.
      Branch: `calummoore/secrets-approved-runs-and-backend-tools-f56z`.
- [x] Run the command, mask its output, and return it to the agent.
      Branch: `calummoore/secrets-approved-runs-and-backend-tools-f56z`.
- [x] Add secret approvals to the receiver.
      Branch: `calummoore/secrets-approved-runs-and-backend-tools-f56z`.
- [x] Relay the backend tools over `tool.call` and `tool.result` (F30).
      Branch: `calummoore/secrets-approved-runs-and-backend-tools-f56z`.
- [x] Drop a backend tool with an invalid name from `welcome`, and send
      `runner.warning`.

## Milestone 12: Files

Depends on: 6

- [x] Add roots, tree snapshots, Git changes, reads, and diffs (F15).
      Branch: `calummoore/files-reports-watches-and-optional-58s3`.
- [x] Add file watches and their limits, behind a platform trait.
      Branch: `calummoore/files-reports-watches-and-optional-58s3`.
- [x] Add the changed files of each turn (F32).
      Branch: `calummoore/files-reports-watches-and-optional-58s3`.
- [x] Add `attachment.put` and the attachment folder (F9).
      Branch: `calummoore/files-reports-watches-and-optional-58s3`.
- [x] Add the `.context/` setup, as a runtime setting (F18 Run).
      Branch: `calummoore/files-reports-watches-and-optional-58s3`.

Merge notes: `.context/agent-runner-extraction/primary-merge.md`.

## Milestone 13: Stats

Depends on: 6

- [x] Read cgroup v2, `/proc`, and `statvfs` in `runner-stats`, behind a
      platform trait. Add macOS (Decision 8). Branch: `calummoore/stats-cpu-memory-and-disk-xz6n`.
- [x] Send `stats.updated` on an interval and on `stats.read`. Branch: `calummoore/stats-cpu-memory-and-disk-xz6n`.

## Milestone 14: Optional reports

Depends on: 12

- [x] Add the listening-port report, as a runtime setting (F16 Run).
      Branch: `calummoore/files-reports-watches-and-optional-58s3`.
- [x] Add the skills report, `skill.read`, and the Codex skill input, as
      a runtime setting (F17a Run).
      Branch: `calummoore/files-reports-watches-and-optional-58s3`.
- [x] Add org skills, behind the `org-skills` Cargo feature (F17b Opt).
      Branch: `calummoore/files-reports-watches-and-optional-58s3`.

## Milestone 15: Self-update

Depends on: 6

- [x] Check the manifest, download changed parts, and stage them (F20).
      Branch: `calummoore/updates-signed-self-update-75ee`.
- [x] Apply at the next start, go back after a failed start, and swap when
      idle. Branch: `calummoore/updates-signed-self-update-75ee`.
- [x] Go back when a new release gets no `welcome` in time (F34).
      Branch: `calummoore/updates-signed-self-update-75ee`.
- [x] Check the signed manifest against the keys of the build before any
      downloaded code runs (Decision 7 D).
      Branch: `calummoore/updates-signed-self-update-75ee`.
- [x] Add the setting that turns self-update off, for a host that ships
      the runner (Decision 7 H).
      Branch: `calummoore/updates-signed-self-update-75ee`.

## Milestone 16: Provider features and measure tool

Depends on: 8, 9, 12

- [x] Poll `boat.restore_marker` and rebuild the file watches after restore
      in `boat` builds (F27).
- [x] Support an optional `agents.env_file` with no default and one JSON
      `mcpServers` reader for both providers' computer tools, independent of
      the restore feature.
- [x] Add `agent-runner measure` for the first agent start after a resume.
      Read a developer login from a file or pipe and gate the live test
      behind `live` and `#[ignore]` (F29).
- [x] Document runner and sidecar systemd units, their out-of-memory
      settings, service accounts, and self-update isolation (F28).

## Milestone 18: The answers of 30 November 2026

Depends on: 16

Apply the answers of 30 November 2026. Four workspaces branch from the
primary branch and merge back. Each applied item deletes its follow-up
item in the same commit.

- [x] Stream and replay: items 10, 12, 13, and 15.
      Branch: `calummoore/answers-stream-and-replay-bcpg`.
- [x] Commands, repairs, and wire rules: items 11, 16, 24, and 25.
      Branch: `calummoore/answers-commands-and-wire-rules-jagm`.
- [x] Credentials and secrets: items 9, 14, and 23, and close item 21.
      Branch: `calummoore/sidecar-credential-gateway-knml`.
- [x] Reports, docs, and tests: items 17, 18, 19, and 20.
      Branch: `calummoore/answers-reports-docs-and-tests-mqdr`.
- [x] Review the merged answers with the `implementation-review` skill,
      and apply the fix rule.

## Milestone 19: The answers of 1 December 2026

Depends on: 18

Apply the answers of 1 December 2026. Three workspaces branch from the
primary branch and merge back.

- [x] Command budget: items 30 and 35.
      Branch: `calummoore/answers-command-budget-oqjg`.
- [x] Revocation: items 31 and 32.
      Branch: `calummoore/answers-revocation-2eqk`.
- [x] Secrets and tests: items 33, 34, and 36.
      On 1 December 2026, chose separate Linux CI invocations for refusal
      and cleanup because they require different cgroup permissions.
      Branch: `calummoore/answers-secrets-and-tests-szm4`.
- [ ] Review the merged answers with the `implementation-review` skill,
      and apply the fix rule.

Command budget design calls, 1 December 2026:

- The runner answers a connection-local cancellation request for a
  registered Stop target. A connection can drop before receiving a turn.
  The answer lets the backend choose the ordinary path only when needed.
  An explicit `stopCancel` echo keeps older peers on their original wire
  behavior. Cancellation results use a bounded outbound queue so a blocked
  write cannot hold command receipt.
- The separate note allowance holds 32 `notice` commands across threads.
  Notes sent with a `turn` and report repairs use ordinary slots. Held
  notes keep their class through reconnects, including when a backend
  starts accepting both offers.
- A notice waiting for its allowance has its own send order. It can wait
  without blocking a user message for the same turn.

## Milestone 17: Verification, commit, review, and pull request

Depends on: every other milestone

- [x] Run the targeted tests and `cargo xtask check`.
- [x] Commit with Conventional Commits and push the branch.
- [ ] Review the complete local diff against `origin/main` with the
      `implementation-review` skill after the push. Report the findings,
      then apply the fix rule: fix the `fix now` findings, record
      follow-up items under `plans/follow-ups/` for the rest, re-review
      once, and report.
- [ ] Delete this plan when the `plans` skill says, under "Deleting the
      plan".
- [ ] Open the pull request. Its description gives the decisions and the
      design calls of this plan with their dates, a permalink to this plan,
      and the follow-up items that the change adds.

## Post-merge follow-up (non-blocking)

- [ ] Run one live Claude turn and one live Codex turn through the sidecar
      in a sandbox.
