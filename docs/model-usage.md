# Model usage

This doc holds the requirements and the decisions in force for the usage
records of the gateway. It covers the usage sink and its metered logins,
the record, the token counts, the raw usage, the Codex price inputs, the
raw tool usage, the metered routes, complete and partial answers,
answers that the agent leaves, the usage reader, delivery, and shutdown.
[Credential sidecar](credential-sidecar.md) gives the gateway and its
routes. The terms are those of the
[architecture doc](architecture.md#terms).

## The usage sink

- A backend that serves the gateway can give it a usage sink. The sink
  takes the usage records of the gateway.
- The sidecar binary has no sink and no setting for one.
- The gateway, not the runner, reports the usage. Reason: the code of the
  agent can reach the runner, so the backend cannot trust a report from
  the runner.
- The sink names the logins that it meters. These are the metered
  logins. By default, a sink meters each login.
- The gateway asks the sink whether it meters the login of the turn
  token, once for each 2xx answer of a [metered route](#metered-routes).
  It asks before it passes the answer on, so the answer waits for the
  reply. The sink replies at once, with no input or output. Reason: the
  gateway must know the choice before the agent can leave the answer.
- For a login that the sink does not meter, the gateway acts as without
  a sink. It does not read the answer and gives no record. It cancels
  the upstream request when the agent closes its connection.
- Rejected alternative: read each answer that the agent leaves to its
  end, for every login. Reason: for a login that the backend does not
  meter, such as a user's own subscription, the read would cost that
  user the rest of the answer with no use to the backend.
- The sink writes no login, token, or secret to a log or an error.

## The record

Each record holds these values:

- The turn ID, the login ID, and the agent of the
  [turn token](credential-sidecar.md#the-turn-token).
- The [request ID](request-hooks.md#the-request-id) of the answer.
- The model that the answer names. It is empty when the answer names no
  model.
- The token counts.
- The [raw usage](#the-raw-usage) of the provider.
- The service tier and the web search count of a Codex answer, as
  [The Codex price inputs](#the-codex-price-inputs) says.
- The [raw tool usage](#the-raw-tool-usage) of a Codex answer.
- The partial flag. It is set for a
  [partial answer](#complete-and-partial-answers).

A price input is a value of an answer that sets its list price, such as
a token count or a web search.

## The token counts

- The record holds five counts: input, output, cache read, cache write,
  and 1-hour cache write.
- The 1-hour cache write is the part of the cache writes with a 1-hour
  life.
- Each count is the number that the provider reports, unchanged. The
  gateway does not convert the counts of one provider to the meaning of
  the other. Reason: the backend owns the prices.
- The gateway holds no price.
- A count that the answer does not report is empty.
- For Claude, the input count excludes the cache reads and the cache
  writes.
- For Codex, the input count includes the cache reads. The output count
  includes the reasoning tokens. The cache write count holds the cache
  writes that the answer reports. The 1-hour cache write count is empty.
- When an answer reports a count more than once, the record holds the
  last value.

## The raw usage

- The raw usage is one JSON object. It merges the top-level keys of each
  complete `usage` object of the answer, in the order that the gateway
  reads them.
- When two usage objects hold the same key, the raw usage keeps the value
  of the later object. So for Claude, the `usage` of `message_delta`
  replaces the same keys of the `usage` of `message_start`.
- The raw usage holds at most 16 KiB of JSON text.
- The record holds the raw usage as JSON text. Each top-level value stays
  as the provider wrote it. Reason: a decoded number can lose digits.
- A usage object that ends early, or that passes the 16 KiB limit of the
  [usage reader](#the-usage-reader), is not complete. It adds no keys.
- A usage object whose keys would take the raw usage past 16 KiB of JSON
  text adds no keys.
- Each of these cases makes the record partial.
- The raw usage is empty when the gateway read no complete usage object.
- The raw usage carries each price input that a provider reports inside
  `usage`, also an input that the provider adds later. Rejected
  alternative: a typed field for each price input. Reason: each new price
  input would then need a release of the gateway.
- The backend parses the usage format of each provider.

## The Codex price inputs

Codex reports price inputs outside `usage`. The record holds two of
them as typed values: the service tier and the web searches. Reason: the
raw usage cannot carry them. Claude reports its web searches inside
`usage`. The record holds the `tool_usage` object of a Codex response as
the [raw tool usage](#the-raw-tool-usage).

- The service tier is the last `response.service_tier` of a stream, or
  the root `service_tier` of a JSON answer.
- The service tier is empty when the answer reports none, and for Claude.
- The web search count is the number of `web_search_call` items whose
  action has the type `search`. Reason: the provider bills only that
  action.
- A stream counts the `item` of each `response.output_item.done` event,
  and no other event. Reason: other events repeat the items, and the
  final event of the ChatGPT route need not list them. So a cut stream
  still counts its finished searches.
- A JSON answer counts the items of its root `output` array. Reason: code
  of the agent can ask for a JSON answer to hide its searches.
- The count is zero when a Codex answer has no such item. It is empty for
  Claude, and for an answer whose body the gateway does not read: an
  answer with a content encoding, or with a content type other than an
  event stream or JSON.
- A partial record holds the searches that the gateway read, also when
  that number is zero. As with each count of a partial record, the
  provider can bill more.

## The raw tool usage

OpenAI reports the price inputs of its hosted tools, such as the tokens
of image generation, in the `tool_usage` object of a response. The raw
tool usage carries them, also an input that OpenAI adds later.

- The raw tool usage merges the top-level keys of each complete
  `tool_usage` object of a Codex answer: the `response.tool_usage` of
  each event of a stream, or the root `tool_usage` of a JSON answer.
- The merge, the 16 KiB limit, the JSON text, and the partial cases are
  those of [the raw usage](#the-raw-usage). The raw tool usage has its
  own 16 KiB limit.
- A `tool_usage` value other than an object or `null` adds no keys and
  makes the record partial.
- A missing `tool_usage` does not make the record partial. Reason:
  OpenAI can omit it.
- The raw tool usage is empty for Claude, and when the gateway read no
  complete `tool_usage` object.
- Rejected alternative: a typed field for each price input of
  `tool_usage`. Reason: each new price input would then need a release
  of the gateway.
- The record keeps the web search count, because OpenAI can omit
  `tool_usage`. A backend can use the `web_search.num_requests` of the
  raw tool usage when it is present, and the web search count when it
  is not.
- Rejected alternative: put `web_search.num_requests` in the web search
  count when it is present. Reason: the backend could then not tell a
  count of billable searches from a count of search actions.
- The record does not carry the container sessions or the file search
  calls of a Codex answer. OpenAI bills them, but `tool_usage` does not
  report them.

## Metered routes

The metered routes are the model routes whose answers give usage records.
Each route is relative to its base in
[Gateway routes](credential-sidecar.md#gateway-routes).

| Agent and login | Method and route |
| --- | --- |
| Claude | `POST /v1/messages` |
| Codex, API key | `POST /responses` |
| Codex, ChatGPT sign-in | `POST /backend-api/codex/responses` |

- For a [metered login](#the-usage-sink), each answer of a metered route
  with a 2xx status gives exactly one record.
- An answer with another status gives no record. Reason: the provider
  does not bill a failed request.
- `POST /v1/messages/count_tokens` gives no record. Reason: the provider
  does not bill it, and its answer counts the input of a planned request,
  not used tokens.
- The ChatGPT `GET` routes and the Git route give no record either.

## Complete and partial answers

- An answer is complete when its final event, or its whole JSON value,
  arrived with its usage, and its body ended without an error. Each
  other answer is partial.
- Rejected alternative: a complete answer when the body fails after the
  final event. Reason: the record would then not show that the upstream
  body failed.
- A Claude stream is complete when the gateway reads the usage of
  `message_start` and a later `message_delta`, then reads `message_stop`.
- The final event of a Codex stream is `response.completed`,
  `response.incomplete`, or `response.failed`. A Codex stream is complete
  when that event holds the usage.
- A streamed answer is complete only when the gateway could read each
  data event.
- These are examples of a partial answer:
  - The answer ended early.
  - The upstream body failed.
  - Shutdown stopped the read of an answer that the agent left.
  - The answer had a content encoding.
  - The answer had a content type other than an event stream or JSON.
  - The gateway could not read the usage of the answer.
- A partial record holds the counts that the gateway could read.
- Each count of a partial record can be lower than the count that the
  provider bills.
- The gateway logs one warning for each partial record. The warning is a
  fixed text with no value. It holds no login detail.

### Answers that the agent leaves

These rules apply to the metered routes for a metered login.

- When the agent closes its connection after the headers of a 2xx answer
  arrive, the gateway reads the rest of the answer. It drops those bytes
  and reports the final usage.
- The close of the connection alone does not make the answer partial.
- At [shutdown](#shutdown), the gateway stops such a read. A read that
  shutdown stops gives a partial record.
- A request that the agent drops before the answer headers arrive gives
  no record. Reason: no provider documents that it bills such a request.
- Rejected alternative: cancel the upstream request when the agent closes
  its connection. Reason: code of the agent could then cut answers on
  purpose, and the record would undercount. A read with a time limit
  fails in the same way, because the agent can ask for filler text and
  close during it.
- Accepted trade-off, decided on 2026-12-02: a
  [Stop](turns-and-agents.md#turns) or an
  [interrupt](turns-and-agents.md#steering) of a Claude turn on a
  metered login costs the rest of the answer. The provider generates the
  rest while the gateway reads it. The same cost likely applies to Codex.
  OpenAI documents that a client cancels a synchronous response when it
  closes the connection, and the gateway refuses background Codex
  requests. Source:
  [OpenAI background mode](https://developers.openai.com/api/docs/guides/background).

## The usage reader

- The usage reader of the gateway reads the usage of an answer as the
  answer passes. It reads a stream of server-sent events and a JSON
  answer.
- The gateway passes every byte of the answer on unchanged and at once.
- The reader keeps no copy of the answer beyond its own small state.
- The reader keeps at most 16 KiB of the JSON text of a `usage` object
  or a `tool_usage` object. It keeps at most 256 bytes of the JSON text
  of a model name or a service tier, with its quotes. When a `usage`
  object exceeds the limit, the reader keeps the counts whose members
  ended before the limit and marks the record partial. A larger model
  name or service tier counts as unread and makes the record partial.
  Reason: the final Codex event repeats the whole answer, so a reader
  without a limit would keep a copy of it.
- The reader follows at most 64 nested levels of a JSON value. A deeper
  value counts as unread. The reader continues after that value and
  marks the record partial.
- The reader writes no body and no header value to a log.
- The gateway does not read an answer without a sink, or for a login
  that the sink does not meter.

## Delivery

- The gateway gives each record to the sink after the answer ends, or
  when shutdown stops the read of an answer that the agent left.
- The gateway never delays the answer for a sink call that records
  usage.
- The gateway calls the sink once for each record. It does not retry a
  failed call. Reason: the sink owns the durability of its records, as a
  [store](sidecar-stores.md#guarantees-of-a-store) does.
- The gateway logs one warning for a failed call. The warning is a fixed
  text with no value. It holds no login detail.

## Shutdown

- At shutdown, the gateway stops each read of an answer that the agent
  left. Each stopped read gives a partial record.
- At shutdown, the gateway waits for each sink call that has started,
  also the call of each stopped read.
  [Shutdown](sidecar-stores.md#shutdown) gives the other work that the
  gateway waits for.
- A backend keeps its sink usable until the gateway has stopped.
- The sink returns from each call, so that the shutdown can end.
