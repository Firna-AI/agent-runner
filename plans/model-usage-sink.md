# Model usage sink

Status: Active. On branch `calummoore/agents-panel-agent-runner-usage-sink-n7bg`, no pull request yet. The pull request that completes the work deletes this plan, as the `plans` skill says.

A backend that embeds the gateway must learn, for each upstream model
answer, the turn ID, the login ID, the agent, the model, and the usage
numbers of the provider. The gateway reads them from the answer as it
passes and hands one record to an optional sink of the backend. The
answer to the agent stays unchanged and undelayed. Mokly Cloud, the first
consumer, meters its monthly AI credit pool from these records at list
price. The change does not cover prices, the runner, the receiver, the
transport, the turn token format, or the gateway routes.

User decisions, from the task message of 2026-12-02 (Cal, through the
Mokly orchestrator):

- The gateway reports usage, not the runner. Reason: the code of the agent
  can reach the runner, so a runner report is not trusted.
- The sink is an optional trait in `GatewaySettings`, with no sink as the
  default. The `agent-runner-sidecar` binary and its TOML settings keep
  their behaviour.
- The gateway passes every byte on unchanged and at once. It keeps no copy
  of a body beyond the small state of its parser, and it logs no body and
  no header value.
- The usage goes out on the task tracker of the gateway, so that
  `Gateway::finish()` waits for it.
- An answer that ends early, or whose usage cannot be parsed, reports what
  it has, marked as partial, and warns once with no login detail.
- No database client, no metrics framework, and no price table. Prices
  stay with the backend.

Design calls, all mine, 2026-12-02:

- Public API in a new module `runner_sidecar::usage`: the trait
  `UsageSink` with `async fn record(&self, usage: ModelUsage) ->
  Result<(), UsageSinkError>`, the record `ModelUsage` with `turn_id`,
  `login_id`, `agent`, `model: Option<String>`, `tokens: TokenUsage`, and
  `partial: bool`, and `TokenUsage` with `input`, `output`, `cache_read`,
  `cache_write`, and `cache_write_1h`, each `Option<u64>`. The new field
  is `GatewaySettings::usage: Option<Arc<dyn UsageSink>>`. Reason: the
  names say what the values are and name no product or storage.
- The counts are the numbers of the provider, unchanged. For Claude,
  `input` excludes the cache reads and the cache writes. For Codex,
  `input` includes `cache_read`, and `output` includes the reasoning
  tokens. Reason: the task says "as each provider
  reports them", and the backend owns the prices. Corrected on
  2026-12-02 after the options check of decision 1: newer OpenAI models
  report `input_tokens_details.cache_write_tokens`, so `cache_write`
  holds it for Codex when the answer reports it.
- `ModelUsage` and `TokenUsage` are `#[non_exhaustive]`, and
  `ModelUsage::new` builds a record. Reason: each answer of decision 1
  then adds fields with no break for a backend.
- `cache_write_1h` is the part of the Claude cache writes with a 1-hour
  life. Reason: the provider reports it, and a 1-hour write costs more
  than a 5-minute write. The runner asks for 1-hour caches for a
  subscription login, and when `promptCacheTtl` is `1h`.
- Each successful answer of `POST /v1/messages`, `POST /responses`, and
  `POST /backend-api/codex/responses` gives exactly one record, also when
  nothing could be read. An answer with a status other than 2xx gives
  none, because the provider bills no failed request.
- `count_tokens` reports no usage. Reason: the provider does not bill it,
  and its answer counts the input of a planned request, not used tokens.
- A Claude stream is complete at `message_stop` after a usage object. A Codex stream is
  complete at `response.completed`, `response.incomplete`, or
  `response.failed` with usage. A JSON answer is complete when its whole
  body parsed with usage. Each other end is partial, also a disconnect of
  the agent, an error in the upstream body, or a content encoding.
- Later usage values of one answer replace earlier ones, field by field.
  Reason: Claude reports cumulative counts in `message_delta`.
- The gateway reports at the end of the answer body, or when the agent
  drops the body, whichever comes first. It calls the sink once and does
  not retry. A failed call warns once. Reason: the sink owns its own
  durability, as the stores do.
- The parser reads only the needed JSON paths and skips every other value
  byte by byte. A captured value has a fixed cap, 16 KiB for a usage
  object and 256 bytes for a string. The options check of decision 1
  raised the first cap from 4 KiB, because a Claude usage object can list
  several model calls in `usage.iterations`. A larger value counts as unparsed.
  Reason: a `response.completed` event repeats the whole answer. The
  model usage doc states both caps, and that the model is empty when the
  answer names none, because a reviewer must see the bound at the
  boundary. The user decision "keep no copy beyond the parser's small
  state" settles this detail.
- Without a sink, the gateway does not wrap or parse the answer.
- The test fixtures follow the published wire formats of each provider.
  Reason: this workspace holds no provider login to record live streams.
  A follow-up item records the live recording.

Design calls from review round 1, all mine, 2026-12-02. Each applies the
option that its finding check recommended:

- Finding 1: the body takes the runtime handle when the gateway wraps it,
  so a body that ends or drops on a thread outside the runtime still
  reports.
- Finding 2: the JSON reader follows at most 64 nested levels. A deeper
  value is skipped by a bracket counter, the reader reads on, and the
  record is partial. The model usage doc states the limit.
- Findings 3 and 4: the counts of every event merge by their path. A
  Claude stream is complete only after the usage of `message_start` and
  of a `message_delta`, then `message_stop`. A streamed answer is
  complete only when each data event could be read, for both agents. This
  replaces the completeness call above. The model usage doc states it.
- Finding 6: the partial warning says "Could not read the complete usage
  of a model answer", because a whole answer can also be unreadable.

Design calls from review round 2, all mine, 2026-12-02:

- Finding 7: each reader has one end-of-input step. The counts of an
  event that the answer cut before its blank line merge into the record,
  and the record stays partial.
- Finding 8: a usage object decodes field by field. A count enters the
  record only after its member ended with `,` or `}`, so a cut number
  never becomes a count. A usage object over the 16 KiB cap keeps the
  counts that ended before the cap, and the record is partial. This
  replaces the cap rule above. The model usage doc states it.
- Finding 10: a gateway test proves that an empty 2xx answer gives one
  empty partial record.
- Finding 11: the overviews link to the metered-route rules.
- Findings 5 and 9, a byte order mark before the first `data:` line, were
  removed twice: each metered upstream starts every event with `event:`.

Contract owners:

- [Model usage](../docs/model-usage.md), new.
- [Credential sidecar](../docs/credential-sidecar.md#gateway-routes).
- [Sidecar stores](../docs/sidecar-stores.md#shutdown).
- The [runner-sidecar README](../crates/runner-sidecar/README.md).

## Decisions for the user

### 1. Price inputs beyond the token counts

- **Severity:** Medium. **Effort:** Medium.
- **Source:** Design.
- **Category:** Docs or spec.
- **Location:** `crates/runner-sidecar/src/usage/`, the new record.
- **Terms:**
  - **Web search:** a search that the provider runs for the model on its
    own servers. Each search has its own list price.
  - **Speed class:** a faster mode of a request at a higher price. Claude
    reports it in `usage.speed`. Codex reports `response.service_tier`,
    where `priority` costs about twice the standard price.
- **Background:**
  - The task names four token counts, and the record holds them.
  - Claude also reports web searches in `usage.server_tool_use`, the
    speed class in `usage.speed`, and US-only inference, which costs 1.1
    times more, in `usage.inference_geo`.
  - A Claude answer can bill more than one model call: a compaction, an
    advisor call, or a fallback. `usage.iterations` lists them, and the
    top-level counts leave some of them out.
  - Codex reports its speed class in `response.service_tier`, and its web
    searches as `web_search_call` output items, not in `usage`.
  - Newer Codex models split their cache writes into 30-minute and
    12-hour parts, at different prices.
- **Problem:** With the token counts only, the backend cannot price web
  searches, a faster speed class, US-only inference, extra model calls,
  or the 12-hour cache writes of Codex.
- **Impact if no action:** A backend that prices at list price charges
  too little for such answers. Code of the agent can turn on fast mode or
  web search through the gateway.
- **Root question:** How does the backend learn every input that sets the
  list price of an answer, also an input that a provider adds later?
- **Options:**
  - **A.** Change nothing. The record holds the token counts only. This
    fails the goal for each answer with a search, a faster speed class,
    US-only inference, or a second model call. Effort: Small.
  - **B.** Add typed fields `web_search_requests` and `service_tier`. It
    misses the speed class of Claude, US-only inference, extra model
    calls, and the 12-hour cache writes. Effort: Small.
  - **C.** Add the raw `usage` object of the provider, capped, beside the
    typed counts. Codex web searches and the Codex speed class are
    outside `usage`, so they still miss. Effort: Small.
  - **D.** Add a typed field for each price input that the providers
    report today: the speed class and service tier, Claude US-only
    inference, a web search count, the split of the Codex cache writes,
    and a list of the model calls of `usage.iterations`. Each new price
    input of a provider then needs a gateway release. Effort: Medium.
  - **E.** Add the raw `usage` object, as C does, under a cap that stays
    bounded. For Claude, merge the `usage` objects of `message_start` and
    `message_delta`, so that a later key replaces an earlier one. Add
    typed reads only for the Codex inputs outside `usage`: the service
    tier, and the count of `web_search_call` items with the `search`
    action. Keep the typed counts. Untyped JSON then crosses a public
    boundary, and the backend parses the usage format of each provider.
    Effort: Medium.
- **Left out:**
  - Prices in the gateway, because a user decision keeps prices with the
    backend.
  - A report from the runner, because a user decision makes the gateway
    the reporter.
  - The price inputs of the request, because the answer reports what ran
    and is better on every point.
  - The usage reports of the providers, because they count by key and by
    day, not by turn, and have no data for subscription logins.
  - The whole answer body to the sink, because it breaks the user
    decision that the gateway keeps no copy of a body.
  - Refusing priced request options, because it breaks the requirements
    that request bodies pass unchanged and that the sidecar adds no model
    filter.
- **Wider fix:** E. A price input that a provider adds inside `usage`
  reaches the backend with no gateway change.
- **Previous examples:** None found.
- **Recommendation:** E. It carries each price input inside `usage`, also
  later ones, and types the two Codex inputs outside it. The first
  recommendation was B. The options check of 2026-12-02 changed it to E,
  because B misses four price inputs. Choose D when the backend must get
  typed values only.
- **Action:** ask the user, because each option except A adds fields to
  the record at the boundary, beyond the counts that the task names.

### 2. A stream that the agent ends early undercounts

- **Severity:** Medium. **Effort:** Medium.
- **Source:** Implementation, from the docs implementor of Milestone 1.
- **Category:** Security.
- **Location:** `docs/model-usage.md`, "Complete and partial answers".
  `docs/credential-sidecar.md`, "Gateway routes", the sentence that the
  sidecar cancels the upstream request when the agent closes its
  connection. `crates/runner-sidecar/src/usage/body.rs`, the report at
  the drop of the body.
- **Terms:**
  - **Turn token:** the signed token of one turn. The agent sends it to
    the gateway in place of the real login.
- **Background:**
  - A Claude stream reports the input and cache counts in its first
    event, with an output count of about 1. It reports the final counts
    in `message_delta` after the last text.
  - A Codex stream reports every count only in its final event, after
    the last text.
  - When the agent closes its connection, the gateway cancels the
    upstream request.
  - Any process of the agent user can read the turn token of a running
    turn.
- **Problem:** Each answer that the agent cuts gives a partial record
  with low counts: no output count for Claude, and no count at all for
  Codex. This happens at each Stop of a user. Code of the agent can also
  read the useful text and then close the connection on purpose.
- **Impact if no action:** A backend that prices from the counts charges
  too little at each Stop, and code of the agent can spend the pool of
  the backend with little or no counted usage.
- **Root question:** How does a backend learn the billed usage of an
  answer that the agent ended early?
- **Options:**
  - **A.** Accept the risk. Add an accepted risk to `model-usage.md`: a
    partial record can hold lower counts than the provider bills, and the
    backend prices a partial record by its own rule. Effort: Small.
  - **B.** After the agent closes the connection, keep reading the
    upstream answer for a short time, and then cancel. It does not stop
    the attack: the agent can ask for filler text after the useful text
    and close during the filler. It changes the cancel requirement of
    `credential-sidecar.md`. Effort: Medium.
  - **C.** When a sink is set, after the agent closes the connection,
    read the upstream answer to its end, drop the bytes, and report the
    final usage. The read ends at `Gateway::finish()`. Each Stop then
    costs the rest of the answer for Claude, because Anthropic stops a
    cut stream. It changes the cancel requirement of
    `credential-sidecar.md`, only for a gateway with a sink. Effort:
    Medium.
  - **D.** Add the size of the request body to each record, so that the
    backend can estimate the input of a partial Codex record. A small
    request can still bill a large input, and D gives no output estimate.
    Effort: Small.
  - **E.** Run each metered exchange as a gateway task, from the upstream
    call to the end of the answer. The connection of the agent only gets
    frames through a small channel. When the agent leaves, before or
    after the answer headers, the task reads on. Each Stop then costs the
    whole answer, also a Stop before the answer starts. Effort: Large.
- **Left out:**
  - A check against a usage report of the provider. It is not per turn,
    it comes late, and subscription logins have no report.
  - A price in the gateway, because the backend owns the prices.
  - Holding back the end of the text until the usage arrives, because
    it breaks the user decision that bytes pass at once.
  - An estimate of the output from the text, because both providers
    bill reasoning that the stream does not show.
  - An upper-bound charge at the start of each request, because a cut
    Codex record has no input count, so each honest Stop costs far too
    much.
- **Wider fix:** E. It removes the control of the agent connection over
  how much of a billed answer the gateway reads.
- **Previous examples:** LiteLLM pull request 54752 replaced a local
  estimate with C for Codex streams. Bifrost issue 9219 reports the same
  undercount.
- **Recommendation:** C. Only C ends both the undercount at each Stop and
  the attack, because the gateway reads the final usage of every cut
  answer. The first recommendation was B. The options check of
  2026-12-02 changed it to C, because B does not stop the attack. E
  protects best only when a provider bills a request cut before its
  first byte, and no provider documents that.
- **Action:** ask the user, because each option except A changes a
  requirement in force, and A accepts a new risk.

## Milestone 1: Documentation

Depends on: none

Write the requirements and the decisions in force for the usage records.

- [x] Add `docs/model-usage.md` with the requirements of the record, the
      metered routes, completeness and the partial flag, delivery and
      shutdown, the sink failure, `count_tokens`, and the trust reason.
- [x] Link it from `docs/credential-sidecar.md`, and narrow the sentence
      that the sidecar keeps no copy of an answer.
- [x] Link it from `docs/sidecar-stores.md`, and add the usage reports to
      the work that the gateway waits for at shutdown.
- [x] Update `docs/architecture.md`: the doc list and the model request
      data flow.

## Milestone 2: The usage sink

Depends on: none

Read the usage from the answer as it passes and deliver one record per
answer to the sink.

- [x] Add the public module `usage` with `UsageSink`, `ModelUsage`,
      `TokenUsage`, and `UsageSinkError`, and the field
      `GatewaySettings::usage`. `Gateway::load` sets no sink.
- [x] Add the bounded streaming JSON reader and the server-sent event
      reader, with unit tests.
- [x] Wrap the body of each successful answer of a metered route when a
      sink is set. Pass each frame on unchanged and at once. Report once,
      on the task tracker, at the end of the body or at its drop.
- [x] Warn once for a partial answer and once for a failed sink, with no
      login detail.
- [x] Add fixtures for each metered route, in streamed and JSON form, and
      gateway tests: each route, a partial stream, a disconnect, a sink
      that fails, a non-2xx answer, `count_tokens`, and `finish` waiting
      for a slow sink. No test asserts elapsed time.

## Milestone 3: Crate README

Depends on: 2

- [x] Update `crates/runner-sidecar/README.md`: the sink in "What This
      Crate Does", "Embed the gateway", "Key Code", and "Related Docs".
- [x] Add the model usage doc to the doc list of the root `README.md`.

## Milestone 4: Verification, commit, review, and pull request

Depends on: every other milestone

- [x] Run `cargo test --locked -p runner-sidecar` and `cargo xtask check`.
- [x] Run each new asynchronous test 10 times.
      Evidence: `.context/model-usage-sink/` (`gate-2.log`, `repeat-runs.txt`).
- [x] Commit with Conventional Commits and push the branch.
- [x] Review the complete local diff against `origin/main` with the
      `implementation-review` skill after the push. Report the findings,
      then apply the fix rule: fix the `fix now` findings, record
      follow-up items under `plans/follow-ups/` for the rest, re-review
      once, and report.
- [ ] Delete this plan when the `plans` skill says, under "Deleting the
      plan".
- [ ] Open the pull request. Its description gives the decisions and the
      design calls of this plan with their dates, a permalink to this plan,
      and the follow-up items that the change adds.
- [ ] Wait for CI to pass, and merge the pull request into `main`.

## Post-merge follow-up (non-blocking)

- [ ] Record live provider streams for each metered route with a real
      login, and compare them with the fixtures.
