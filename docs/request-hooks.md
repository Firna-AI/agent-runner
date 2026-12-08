# Request hooks

This doc holds the requirements and the decisions in force for the
request hooks of the gateway. It covers the hooks, the request ID, the
start call and its refusals, the end call, the rules for a backend, and
shutdown. [Credential sidecar](credential-sidecar.md) gives the gateway
and its routes. [Model usage](model-usage.md) gives the usage records.
The terms are those of the [architecture doc](architecture.md#terms).

Each process of the agent user can read the turn token of a running
turn, as the [accepted risks](credential-sidecar.md#accepted-risks) say.
So code of the agent can start many model requests at once. A backend
that checks a limit when a request starts and charges the answer when it
ends lets all of these requests pass the check. With the request hooks,
the backend decides on each request before the gateway forwards it, and
learns how the request ended. For example, the backend can hold the
largest cost of a request before the gateway forwards it, and end the
hold when the request ends.

## The hooks

- A backend that serves the gateway can give it request hooks. The hooks
  are a start call and an end call for each model request and each Git
  request of a turn.
- The sidecar binary has no hooks and no setting for them.
- A gateway without hooks admits each request that passes its other
  checks.
- The revoke route gets no hook call.
- The hooks get no turn token, no login, and no secret.
- Rejected alternative: hooks in the revocation store. Reason: the
  revocation store sees no route and no body, so a backend could not
  tell what a request costs.

## The request ID

- The gateway gives each model request and each Git request a new random
  ID. The ID is a version 4 UUID.
- The start call, the end call, and the usage record of a request carry
  the same ID.
- Each usage record holds the ID of its request, also in a gateway
  without hooks.
- The revoke route gets no ID.

## The start call

- The gateway makes one start call for each model request and each Git
  request that passed every earlier check: the route, the Claude
  markers, the turn token, and the revocation store.
- A model request must also pass the checks of its body before the start
  call: the size limit, and the checks of the Codex upload routes.
- The gateway makes the start call before the final read of the model
  login. On the Git route, it makes the start call before the read of the
  GitHub login. So the final read of the login stays directly before the
  upstream call.
- The start call gets the request ID, the signed claims of the turn
  token, the route, and the body.
- The body is the body exactly as the upstream gets it. It is empty for
  the Git route and for a `GET` route without a body.
- Rejected alternative: typed fields for the model, `max_tokens`, and the
  other price inputs of a request. Reason: the backend owns the prices
  and the price inputs, as for [the raw usage](model-usage.md#the-raw-usage).
  So a new price input needs no release of the gateway.
- The start call runs to its end, also when the agent closes its
  connection while the call runs.
- The start call admits the request or refuses it.

### Refusals

| Refusal | Status | Type | Code |
| --- | --- | --- | --- |
| The turn may not start the request. | HTTP 403 | `permission_error` | `request_refused` |
| The request must wait until other requests end. | HTTP 429 | `rate_limit_error` | `request_busy` |
| The backend could not decide. | HTTP 503 | `api_error` | `request_check_unavailable` |

- A refused request gets the answer of its refusal.
- After a refusal, the gateway makes no upstream call and no login read
  for the request, and no end call.
- The answer of a busy request has no `retry-after` header. Reason: the
  agent program then retries with its own backoff.
- A start call that stops with no outcome gets the answer of a backend
  that could not decide.

## The end call

- The gateway makes exactly one end call for each request that the start
  call admitted. It makes no end call for another request.
- The end call comes after the start call has returned.
- The end call gets the request ID and the HTTP status of the answer of
  the gateway to the agent.
- That status is the upstream status, or the status of a later refusal
  of the gateway. Examples are `login_unavailable` at the final read of
  the login, and `model_upstream_unavailable`.
- The end call gets no status when the request ended with no answer. An
  example is an agent that closed its connection before the headers of
  the answer arrived.
- When the agent closes its connection while the start call runs, and
  the start call then admits the request, the end call gets no status.
  The request makes no upstream call.
- The end call says whether the usage sink gets a usage record of the
  answer. It says so only for an answer whose usage the gateway reads for
  the sink, as [Metered routes](model-usage.md#metered-routes) says.
- The usage record can reach the sink before or after the end call.
- The gateway makes the end call in the background when it gives the
  answer. The answer never waits for the end call.
- Rejected alternative: an end call after the body of the answer ends.
  Reason: a backend that meters ends the request of a 2xx answer with its
  usage record, so the end call then waits for no stream.

## Rules for a backend

- The hooks keep no copy of the body after the start call returns.
  Reason: the body holds the conversation of the turn.
- The hooks write no part of the body to a log or an error.
- The hooks return from each call, so that the shutdown can end.
- A backend keeps its hooks usable until the gateway has stopped.

## Shutdown

- At shutdown, the gateway waits for each start call and each end call
  that has started. [Shutdown](sidecar-stores.md#shutdown) gives the
  other work that the gateway waits for.
