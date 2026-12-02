# Usage record follow-ups

Status: Active. On branch `calummoore/agents-panel-agent-runner-usage-follow-xr2r`, no pull request yet. The pull request that completes the work deletes this plan, as the `plans` skill says.

This plan closes three follow-up items of the usage sink of PR #18, in
`crates/runner-sidecar`. Mokly Cloud is the first consumer. It meters a
monthly pool of AI credits at list price from the usage records of the
gateway. Cal answered the three items on 2026-12-02:

- `plans/follow-ups/usage-records-miss-price-inputs.md`: option **E**. Add
  the raw `usage` object of the provider, capped, to `ModelUsage`. For
  Claude, merge the `usage` objects of `message_start` and
  `message_delta`, so that a later key replaces an earlier one. Add typed
  reads of the Codex `response.service_tier` and of the count of
  `web_search_call` output items with the `search` action. Keep the typed
  counts and `#[non_exhaustive]`. Rejected: A (change nothing), B (two
  typed fields), C (raw object only), and D (a typed field for each price
  input). Reason: E carries each price input inside `usage`, also later
  ones, and types the two Codex inputs outside it.
- `plans/follow-ups/cut-model-answers-undercount-usage.md`: option **C**.
  When a usage sink is set, after the agent closes its connection, read
  the upstream answer to its end, drop the bytes, and report the final
  usage. The read stops at `Gateway::finish()`. Without a sink, keep the
  cancel. Accepted trade-off: a Claude Stop then costs the rest of the
  answer. Rejected: A (accept the risk), B (read for a short time), D
  (request size), and E (a gateway task from the upstream call). Reason:
  only C ends both the undercount at each Stop and the attack of an agent
  that closes on purpose.
- `plans/follow-ups/gateway-logs-lack-a-secret-check.md`: option **A**.
  One log helper with fixed text and no values, and a Clippy ban on the
  raw `tracing` macros in `crates/runner-sidecar/clippy.toml`. Cal's
  answer approves this new lint. Rejected: B (one capture test for each
  warning) and C (a capture of every gateway test). Reason: A keeps every
  value out of each gateway event at the lowest cost.

Out of scope: the runner, the receiver, the transport, the turn token
format, the gateway routes, prices, a database client, and a metrics
framework.

Contract owners:

- [Model usage](../docs/model-usage.md).
- [Credential sidecar](../docs/credential-sidecar.md), "Gateway routes".
- [Sidecar stores](../docs/sidecar-stores.md), "Shutdown".
- The [runner-sidecar README](../crates/runner-sidecar/README.md).

## Design

### Raw usage and the two Codex reads

New public fields of `ModelUsage`. `TokenUsage` keeps `Copy`, so the new
fields go in `ModelUsage`.

- `provider_usage: Option<serde_json::Map<String, serde_json::Value>>`.
  The `usage` objects of the answer, merged at the top level in the order
  that the reader reads them. A later key replaces an earlier one. It is
  `None` when the reader read no complete usage object.
- `service_tier: Option<String>`. Codex only. The last
  `response.service_tier` of a stream, or the root `service_tier` of a
  JSON answer. The reader keeps at most 256 bytes of its JSON text, as for
  the model. `None` for Claude.
- `web_searches: Option<u64>`. Codex only. The number of
  `web_search_call` items whose `action.type` is `search`. In a stream,
  the reader counts the `item` of each `response.output_item.done` event.
  In a JSON answer, it counts the elements of the root `output` array.
  `Some` for each Codex answer that the reader reads, also `Some(0)`.
  `None` for Claude and for an answer that the reader cannot read.

Design calls, by the orchestrator on 2026-12-02:

- The merge rule applies to every agent, not only to Claude. A Codex
  answer reports `usage` once, so the result is the same, and one rule is
  simpler.
- The type is a `serde_json::Map`, not raw JSON text. Reason: the merge
  works on keys, and a backend reads keys. `serde_json` becomes part of
  the public API of the crate.
- Design call, by the orchestrator on 2026-12-02, after review finding 8:
  the type becomes `RawUsage`, a newtype over the JSON text of the merged
  object, and replaces the `serde_json::Map` call above. The merge keeps
  each top-level value as raw JSON text. Reason: a decoded value can lose
  digits, such as an integer above `u64` or a decimal with more than 17
  digits. Turning on `serde_json/arbitrary_precision` instead would reach
  every crate of a build and break the decoding of runner events with a
  fractional number. `serde_json` leaves the public API again.
- Cap: a usage object that the reader cuts at the 16 KiB capture limit
  adds no keys. The merged object stays at or below 16 KiB of JSON text.
  A merge that would pass that size adds no keys. Both cases mark the
  record partial. Reason: a cut object cannot parse, and a stream with
  many usage events must not grow the record without a bound.
- A stream counts web searches from `response.output_item.done` only.
  Reason: the terminal event repeats the items, `output_item.added`
  repeats them too, and the ChatGPT backend need not repeat them in the
  terminal event. A cut stream then still counts the finished searches.
- A JSON answer counts web searches too. Reason: code of the agent can
  ask for a JSON answer to hide its searches.

### Read on after the agent leaves

- `MeteredBody` keeps the `stopping` token of the gateway jobs beside the
  task tracker.
- When the body drops before the answer ends, it moves the upstream body
  and its reader into a task on the gateway task tracker. The task reads
  each frame, gives the data to the reader, and drops it. At the end of
  the answer it reports the record. An upstream error, or the `stopping`
  token, ends the read and gives a partial record.
- Without a sink, or on a route that is not metered, the body is not
  wrapped, so the drop still cancels the upstream request.
- A request that the agent drops before the answer headers arrive still
  gives no record.

### One log helper

- A new module holds a `Warning` enum with one variant for each fixed
  warning text, and the one function that logs it through
  `tracing::warn!`. That function carries the one
  `#[expect(clippy::disallowed_macros, reason = "...")]` of the crate.
- `crates/runner-sidecar/clippy.toml` adds `disallowed-macros` for the
  `tracing` event and span macros. The TLS entries stay identical to the
  workspace `clippy.toml`.
- Design call, by the orchestrator on 2026-12-02: each warning keeps its
  text. The `tracing` target of each warning becomes the module of the
  helper. Reason: a function helper cannot set the target of its caller,
  and no requirement names the target.
- Design call, by the orchestrator on 2026-12-02: the helper builds its
  event with the public `tracing` callsite API, a static
  `DefaultCallsite` and `Metadata`, and `Event::dispatch`, not with
  `tracing::warn!`. Reason: Clippy 1.95 reports `disallowed_macros` at
  crate scope, so no `#[expect]` on the helper or its module can cover
  the macro. The event keeps the level, the `message` field, and the
  filters of the macro.
- Design call, by the orchestrator on 2026-12-02: the test capture
  helper keeps a second, idle dispatcher. Reason: all warnings now share
  one callsite, and without a second dispatcher the first thread that
  registers it fixes its interest for every test thread. The parallel
  unit suite passed 2 of 10 runs without it and 10 of 10 with it.

## Milestone 1: Documentation

Depends on: none

The docs state the requirements of the three answers. The code milestones
run in parallel, because this plan holds the approved design.

- [x] `docs/model-usage.md`: the record fields, the merge and the cap, the
      two Codex reads, the read after the agent leaves, partial answers,
      delivery, shutdown, the accepted trade-off with its date, and the
      fixed-text warnings.
- [x] `docs/credential-sidecar.md`: the cancel rule of "Gateway routes".
- [x] `docs/sidecar-stores.md`: "Shutdown" stops the reads of answers
      that the agent left.
- [x] `docs/architecture.md`: change only where a component or a boundary
      changes.
- [x] `crates/runner-sidecar/README.md`: the usage sink fields, when
      `record` runs, the log helper rule, and Key Code.
- [x] Update each follow-up item that names a changed decision or
      section.

## Milestone 2: Raw usage and the Codex reads

Depends on: none

- [x] Read the raw `usage` objects, merge them, and cap them.
- [x] Read the Codex service tier and count the Codex web searches.
- [x] Tests at the reader and at the gateway.

## Milestone 3: Read on after the agent leaves

Depends on: none

- [x] Pass the `stopping` token to `MeteredBody`.
- [x] Read a dropped body to its end on the task tracker, and stop the
      read at `Gateway::finish()`.
- [x] Tests: a dropped body reports the final usage, and `finish` stops
      the read with a partial record.

## Milestone 4: One log helper

Depends on: none

- [x] Add the helper and move the nine warnings to it.
- [x] Ban the raw `tracing` macros in `crates/runner-sidecar/clippy.toml`.

## Milestone 5: Verification, commit, review, and pull request

Depends on: every other milestone

- [ ] Run the targeted tests and `cargo xtask check`.
- [ ] Commit with Conventional Commits and push the branch.
- [ ] Review the complete local diff against `origin/main` with the
      `implementation-review` skill after the push. Report the findings,
      then apply the fix rule: fix the `fix now` findings, record
      follow-up items under `plans/follow-ups/` for the rest, re-review
      once, and report.
- [ ] Delete this plan and the three follow-up items when the `plans`
      skill says, under "Deleting the plan".
- [ ] Open the pull request, wait for CI, and merge it. Its description
      gives the decisions and the design calls of this plan with their
      dates, a permalink to this plan, and the follow-up items that the
      change adds.
