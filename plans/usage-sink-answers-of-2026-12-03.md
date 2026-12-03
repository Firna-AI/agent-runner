# Usage sink answers of 2026-12-03

Status: Active. On branch `calummoore/agents-panel-agent-runner-answers-of-c5f4`, no pull request yet. The pull request that completes the work deletes this plan, as the `plans` skill says.

Mokly Cloud (`mokly-ai/mokly`) is the first consumer of the usage sink of
`runner-sidecar`. It meters a monthly pool of AI credits from the usage
records of the gateway. This plan builds five changes in
`crates/runner-sidecar` that Cal chose on 2026-12-03. It closes four
follow-up items. It does not change the runner, the receiver, the
transport, the turn token format, or the gateway routes.

## Decisions

Cal answered on 2026-12-03, through the orchestrator of the Mokly
workspace "adding agents panel plan". Each follow-up item gives the full
options.

1. `plans/follow-ups/codex-tool-usage-is-not-carried.md`: **C**. Carry the
   Codex `tool_usage` object of a response as a second raw object of
   `ModelUsage`, with the same 16 KiB cap, partial rule, and merge as
   `provider_usage`. Keep `web_searches`. Not chosen: **A** change nothing,
   **B** a typed field for image generation tokens, **D** C with
   `web_searches` replaced, **E** a map of listed raw objects, **F** refuse
   hosted tools.
2. `plans/follow-ups/handle-spawn-escapes-the-tracker-ban.md`: **B**. Add
   `tokio::runtime::Handle::spawn` and `tokio::runtime::Handle::spawn_blocking`
   to `disallowed-methods` in `crates/runner-sidecar/clippy.toml`. Cal's
   answer approves this lint. Not chosen: **A** change nothing, **C** one
   `Jobs` spawn method.
3. `plans/follow-ups/failed-body-after-final-event-is-ambiguous.md`: **A**.
   `docs/model-usage.md` says that an answer whose body fails after its
   final usage arrived gives a partial record, as the code does. Not
   chosen: **B** treat it as complete.
4. `plans/follow-ups/metering-tests-use-handwritten-stores.md`: **B**. Add a
   test-only way to build the gateway with the file stores and a recording
   sink, and move the metering tests to it. Not chosen: **A** generated
   mocks, **C** change nothing.
5. Mokly decision 50: **B**. The usage sink names the logins that it
   meters. The gateway reads a cut answer to its end only for those. Other
   logins cancel at once, as without a sink. Not chosen: **A** read to the
   end on every login, **C** two gateways, one with a sink and one
   without.

Cal said on 2026-12-01 that Mokly may make the change and merge its own
pull request after the review.

## Design

Each item is my call of 2026-12-03 unless it names a decision.

- **Tool usage (decision 1):** `ModelUsage` gains
  `provider_tool_usage: Option<RawUsage>`. The reader selects the
  `tool_usage` key of a Codex answer where it selects `service_tier`: in
  the `response` object of a stream event, and in the root object of a
  JSON answer. It merges each complete object by top-level key, later
  keys win, at most 16 KiB of JSON text. An object that ends early, passes
  the cap, has a value other than an object or `null`, or would take the
  merge past the cap adds no keys and makes the record partial. A missing
  `tool_usage` does not make the record partial, because OpenAI can omit
  it. It is `None` for Claude and when the answer has no complete
  `tool_usage` object.
- **Metered logins (decision 5):** `UsageSink` gains a provided method
  `fn meters(&self, login_id: &str) -> bool`, which returns `true` by
  default.
  - It is synchronous. Reason: the gateway asks it before it passes on
    the answer, so the answer waits for the reply, and a synchronous
    method that does no input or output keeps that wait short. The gateway
    must know the choice before the agent can leave the answer. Review
    finding 114 of 2026-12-03 narrowed the no-delay rule of "Delivery" in
    `docs/model-usage.md` to the sink calls that record usage. Not
    chosen: a set of metered logins that the backend gives in advance,
    which needs no call while the answer waits but replaces this public
    method and can lag the logins of the backend.
  - The default keeps the behaviour on `origin/main` for a sink that does
    not override it, and a sink that forgets it still meters each answer.
  - The gateway asks once for each 2xx answer of a metered route, with
    the login ID of the turn token. When the sink returns `false`, the
    answer is treated as without a sink: the gateway does not read it,
    gives no record, and cancels the upstream request when the agent
    closes its connection. Reason: decision 50 B makes each login act as
    the gateway of option C that serves it, and that gateway has no sink
    for logins that the backend does not meter.
- **Test-only gateway (decision 4):** a Cargo feature `test-support` of
  `runner-sidecar` adds `Gateway::load_with_usage(path, usage)`. It loads
  the TOML settings and the file stores, as `Gateway::load` does, and sets
  the usage sink. The crate's own integration tests turn the feature on
  through a dev-dependency on the crate itself. The sidecar binary keeps
  no sink and no setting for one. The fixture `MeteredGateway::start`
  writes a settings file with one login whose ID is the login ID of the
  fixture turn tokens. The in-memory stores stay for the store contract
  tests.
- **Spawn lint (decision 2):** the two entries reuse the reason of the
  current spawn entries. `tokio::task::spawn_blocking` stays allowed,
  because each of its calls awaits its task in place.
- **Partial body failure (decision 3):** a docs-only change. The
  definition of a complete answer adds that its body ended without an
  error.

Contract owners:

- [Model usage](../docs/model-usage.md).
- [Credential sidecar](../docs/credential-sidecar.md), the cancel rule.
- The [runner-sidecar README](../crates/runner-sidecar/README.md).

## Milestone 1: Documentation

Depends on: none

The docs state the requirements of the five decisions. The names of the
public API come from the design above.

- [x] `docs/model-usage.md`: the tool usage, the metered logins in the
      record count and in "Answers that the agent leaves", the definition
      of a complete answer, and "The usage reader".
- [x] `docs/credential-sidecar.md`: the cancel rule names the metered
      logins.
- [x] `docs/sidecar-stores.md`: check it, and change it only where it
      states a rule that changes.
- [x] `crates/runner-sidecar/README.md`: "Usage sink" and "Development".

## Milestone 2: Code and tests

Depends on: none. The design fixes the public names, so it runs beside
Milestone 1.

- [x] Ban `Handle::spawn` and `Handle::spawn_blocking` in
      `crates/runner-sidecar/clippy.toml`, and prove that Clippy reports a
      call of each.
- [x] Add the `test-support` feature and `Gateway::load_with_usage`, and
      move the metering tests to the file stores.
- [x] Add `UsageSink::meters`, and wrap an answer only for a metered
      login, with a gateway test of a cut answer and of a complete answer
      on a login that the sink does not meter.
- [x] Carry `tool_usage` as `provider_tool_usage`, with reader tests for
      a stream and a JSON answer and one gateway test.

## Milestone 3: Verification, commit, review, and pull request

Depends on: 1, 2

- [x] Run the targeted tests and `cargo xtask check`.
      Logs: `.context/usage-sink-answers-of-2026-12-03/gate-*.log`.
- [x] Commit with Conventional Commits and push the branch.
- [ ] Review the complete local diff against `origin/main` with the
      `implementation-review` skill after the push. Report the findings,
      then apply the fix rule: fix the `fix now` findings, record
      follow-up items under `plans/follow-ups/` for the rest, re-review
      once, and report.
- [ ] Delete this plan and the four closed follow-up items, as the
      `plans` skill says under "Deleting the plan".
- [ ] Open the pull request into `main`, wait for CI, and merge it. Its
      description gives the decisions and the design calls with their
      dates, a permalink to this plan, and the follow-up items that the
      change adds and closes.
