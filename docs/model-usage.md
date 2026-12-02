# Model usage

This doc holds the requirements and the decisions in force for the usage
records of the gateway. It covers the usage sink, the record, the token
counts, the metered routes, complete and partial answers, the usage
reader, delivery, and shutdown.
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
- The sink writes no login, token, or secret to a log or an error.

## The record

Each record holds these values:

- The turn ID, the login ID, and the agent of the
  [turn token](credential-sidecar.md#the-turn-token).
- The model that the answer names. It is empty when the answer names no
  model.
- The token counts.
- The partial flag. It is set for a
  [partial answer](#complete-and-partial-answers).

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

## Metered routes

The metered routes are the model routes whose answers give usage records.
Each route is relative to its base in
[Gateway routes](credential-sidecar.md#gateway-routes).

| Agent and login | Method and route |
| --- | --- |
| Claude | `POST /v1/messages` |
| Codex, API key | `POST /responses` |
| Codex, ChatGPT sign-in | `POST /backend-api/codex/responses` |

- When a sink is set, each answer of a metered route with a 2xx status
  gives exactly one record.
- An answer with another status gives no record. Reason: the provider
  does not bill a failed request.
- `POST /v1/messages/count_tokens` gives no record. Reason: the provider
  does not bill it, and its answer counts the input of a planned request,
  not used tokens.
- The ChatGPT `GET` routes and the Git route give no record either.

## Complete and partial answers

- An answer is complete when its final event, or its whole JSON value,
  arrived with its usage. Each other answer is partial.
- A Claude stream is complete when the gateway reads the usage of
  `message_start` and a later `message_delta`, then reads `message_stop`.
- The final event of a Codex stream is `response.completed`,
  `response.incomplete`, or `response.failed`. A Codex stream is complete
  when that event holds the usage.
- A streamed answer is complete only when the gateway could read each
  data event.
- These are examples of a partial answer:
  - The answer ended early.
  - The agent closed the connection.
  - The upstream body failed.
  - The answer had a content encoding.
  - The answer had a content type other than an event stream or JSON.
  - The gateway could not read the usage of the answer.
- A partial record holds the counts that the gateway could read.
- Each count of a partial record can be lower than the count that the
  provider bills.
- The gateway logs one warning for each partial record. The warning holds
  no login detail.

## The usage reader

- The usage reader of the gateway reads the usage of an answer as the
  answer passes. It reads a stream of server-sent events and a JSON
  answer.
- The gateway passes every byte of the answer on unchanged and at once.
- The reader keeps no copy of the answer beyond its own small state.
- The reader keeps at most 16 KiB of the JSON text of a usage object,
  and 256 bytes of the JSON text of a model name with its quotes. When
  a usage object exceeds the limit, the reader keeps the counts whose
  members ended before the limit and marks the record partial. A larger
  model name counts as unread and makes the record partial. Reason: the
  final Codex event repeats the whole answer, so a reader without a limit
  would keep a copy of it.
- The reader follows at most 64 nested levels of a JSON value. A deeper
  value counts as unread. The reader continues after that value and
  marks the record partial.
- The reader writes no body and no header value to a log.
- Without a sink, the gateway does not read the answer.

## Delivery

- The gateway gives each record to the sink after the answer ends, or
  after the agent closes the connection.
- The gateway never delays the answer for the sink.
- The gateway calls the sink once for each record. It does not retry a
  failed call. Reason: the sink owns the durability of its records, as a
  [store](sidecar-stores.md#guarantees-of-a-store) does.
- The gateway logs one warning for a failed call. The warning holds no
  login detail.

## Shutdown

- At shutdown, the gateway waits for the sink calls that have started.
  [Shutdown](sidecar-stores.md#shutdown) gives the other work that the
  gateway waits for.
- A backend keeps its sink usable until the gateway has stopped.
- The sink returns from each call, so that the shutdown can end.
