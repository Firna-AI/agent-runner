# Sidecar stores

This doc holds the requirements and the decisions in force for the logins,
turn revocation, and the stores of the gateway. It extends the
[credential sidecar doc](credential-sidecar.md).
[Model usage](model-usage.md) covers the usage records of the gateway.
The terms are those of the [architecture doc](architecture.md#terms).

## The stores

- The gateway reads its logins from a login store. It keeps the turn
  revocations in a revocation store.
- The sidecar keeps its logins and its revocations in private files.
  [The file stores](#the-file-stores) gives their rules.
- A backend can serve the same gateway with its own login store and its
  own revocation store. Reason: a backend can then keep many logins in
  its own database and run several gateways that share them.
- A backend that supplies a store takes on the
  [guarantees of a store](#guarantees-of-a-store).

## Logins

- Each login has an ID, an agent, a kind, and an upstream.
- An OAuth login is a Claude subscription token with a refresh token, or
  a ChatGPT sign-in.
- A fixed token is a Claude subscription token with no refresh token,
  such as the token that `claude setup-token` prints. Only Claude can use
  a fixed token. Its kind is `token`, so its
  [turn token](credential-sidecar.md#the-turn-token) has the prefix
  `sk-ant-oat01-`.
- Model logins and GitHub logins have separate IDs. One ID can name a
  model login and a GitHub login.
- The gateway reads each login from the login store at each request. So
  a login can appear, change, or go while the gateway runs.
- A model request takes its credential and its upstream settings from
  one final read of the login. The gateway makes that read after the
  request body arrives, directly before the upstream call. This holds
  for API keys, fixed tokens, and OAuth logins.
- A Git request takes the tokens and the settings of its GitHub login
  from one current read of the login.
- A model `loginId` that the login store does not hold fails the
  [checks of each request](credential-sidecar.md#checks-of-each-request),
  with `turn_token_invalid`. A model login that is gone, or changed its
  agent or kind, at the final read gets the same answer.
- A `githubLoginId` that the login store does not hold gets HTTP 403
  with `login_unavailable`.
- A failed read of the login store gets HTTP 403 with
  `login_unavailable`. A login that fails the checks of the sidecar
  settings gets the same answer. This holds for each read, also for the
  final read.

## Refresh

The rotation right of a login is the right to refresh it. The login store
gives the rotation right.

- Before a request uses an OAuth login or a GitHub login, the gateway
  refreshes an expired or expiring access token.
- The gateway renews each login that the login store names for renewal
  before the login expires, also when no request uses the login.
- The gateway never refreshes or renews a fixed token, also when the
  login store names it for renewal. It never asks the login store for
  the rotation right of a fixed token.
- Each login has one refresh at a time, across every gateway that shares
  the login store. A gateway refreshes a login only while it holds the
  rotation right.
- A gateway waits at most 60 seconds for the rotation right of a login.
  It then answers HTTP 403 with `login_unavailable`. The same limit
  applies to renewal.
- With the rotation right, the gateway reads the login again. When
  another gateway already saved new tokens, the gateway uses them and
  makes no refresh. When this read shows changed login settings, the
  request gets HTTP 403 with `login_unavailable`.
- The gateway saves each rotated refresh token in the login store before
  it uses the new access token.
- Each save names the tokens that it replaces. When the store holds other
  tokens, or no longer holds the login, it reports the save as
  superseded. A superseded save gets HTTP 403 with `login_unavailable`.
- A failed refresh or a failed save gets HTTP 403 with
  `login_unavailable`.
- After a failed save, the gateway keeps the new tokens and the rotation
  right. It refuses the requests of that login with `login_unavailable`.
  It tries the save again in the background, with a delay that grows to
  at most 30 seconds. It does not wait for another request.
- The gateway releases the right when the save succeeds or the store
  reports it as superseded. It also releases the right when the store no
  longer holds the login. While it holds the right, no gateway refreshes
  again from the old refresh token.
- A refresh runs to its end, also when its request ends first.
- The gateway never passes an upstream 401 of an OAuth login on. It
  refreshes the login once, and answers HTTP 502 with
  `model_upstream_unavailable`, so that the agent program sends the
  request again. Reason: a 401 makes the agent program try to renew its
  own placeholder.
- The gateway never passes an upstream 401 of a fixed token on, for the
  same reason. It makes no refresh, and answers HTTP 403 with
  `login_unavailable`. Rejected alternative: HTTP 502, as for an OAuth
  login. Reason: the agent program would then repeat a request that
  cannot succeed.
- The gateway keeps no rejected access token. It keeps only a digest of
  the token and its expiry as a rejection marker, so that it does not
  use that token again.
- A rejection marker stays until its access token expires, also after a
  successful save or save retry. The gateway then forgets the marker.
- A refresh that returns an access token with a rejection marker still
  saves the new refresh token. The request gets HTTP 403 with
  `login_unavailable`.
- When a read returns an access token with a rejection marker, for
  example after a restore, the gateway refreshes the login before any
  upstream call.
- After a refresh, a body-less `GET` can replay once. A model upload goes
  to the upstream once.

## Login refusals

A provider gives a lasting refusal when it refuses a login until the
owner of the login acts. The gateway reports each lasting refusal to the
login store. Reason: a backend can then mark the login and stop choosing
it for turns.

- These three cases give a report, and no other case does:
  - The provider answers HTTP 401 to a model request with an API key or
    a fixed token.
  - After a refresh of an OAuth login, the provider answers HTTP 401
    again in the same request. Only these requests can meet this case: a
    body-less `GET` that replays, and a ChatGPT responses request whose
    account check started the refresh.
  - The token endpoint refuses to refresh an OAuth login or a GitHub
    login, because its grant is bad. This holds for the refresh of a
    model request, of a Git request, and of a renewal.
- A grant is bad when the token endpoint answers HTTP 401. A grant is
  also bad when the answer holds one of these OAuth error codes:
  `invalid_grant`, `bad_refresh_token`, `refresh_token_expired`,
  `refresh_token_reused`, or `refresh_token_invalidated`. The first is
  the code of RFC 6749 for a bad grant. The providers use the others for
  a bad refresh token. GitHub sends `bad_refresh_token` with HTTP 200.
- A 2xx answer that holds a usable grant or a new refresh token is never
  a bad grant, also when it holds one of these codes. The gateway uses
  the grant or saves the token, as [Refresh](#refresh) says. Reason: the
  saved token can still work.
- To find an error code, the gateway reads at most 64 KiB of the body of
  an answer that is not 2xx. A longer body holds no error code for this
  rule. Reason: the gateway reads the body while it holds the rotation
  right. A 2xx answer has no such limit. Reason: a limit there could
  refuse a usable grant.
- A failed connection, a timeout, HTTP 429, and HTTP 5xx are never a bad
  grant. Each other answer is not a bad grant, for example HTTP 400 with
  `invalid_request`, or HTTP 403 with no OAuth error code. Reason: the
  report is for lasting refusals.
- HTTP 400, 403, 429, and 5xx of a model request give no report. The
  first 401 of an OAuth login gives none. It starts a refresh. Rejected
  alternative: a report of each failed request. Reason: a backend would
  then mark a working login after a short outage.
- Each refused request or renewal gives one report. A report names its
  case and the ID of the login that the refused request or renewal read.
  It holds no token, no secret, and no turn ID.
- A login store that acts on reports gives a login a new ID when it
  replaces the credential or the settings of the login. A save of rotated
  tokens keeps the ID. Reason: a late report then never names a
  credential that replaced the refused one. The gateway cannot check this
  rule. Rejected alternative: a comparison value of the refused credential
  in each report. Reason: it changes the login store interface of each
  backend that supplies a store.
- The gateway sends each report in the background. The answer does not
  wait for the report. A report that has started runs to its end, also
  when its request ends first.
- A report changes no answer. When a report fails, the gateway logs a
  warning with no login detail.

## Turn revocation

- At turn end the runner sends `POST /v1/turn/revoke` with the turn token
  in `Authorization: Bearer` and an empty body. It replaces the model base
  suffix of `gatewayUrl` with the revoke path on the same origin.
- The runner attempts the call before publishing the terminal event when
  it has a usable gateway URL and the token. A failed call still lets the
  turn end.
- The gateway checks the signature and expiry. It then records the
  revocation in the revocation store. It replies with HTTP 204 only after
  the store reports the record durable. A store failure gets HTTP 503
  with `revocation_unavailable`.
- A revocation that the gateway started runs to its end, also when the
  caller disconnects.
- A repeated call for the same unexpired token can also return 204.
  Revocation only removes access and makes no provider call.

## The revocation store

- Model and Git requests ask the revocation store whether the turn token
  can start a request.
- The store gets the signed claims and the SHA-256 digest of the token,
  but not the token. The claims hold the `turnId`. So a backend store can
  also refuse the token of a turn that its records show as ended.
- A refusal or a failure of the store fails the
  [checks of each request](credential-sidecar.md#checks-of-each-request),
  with `turn_token_invalid`. Reason: a store failure must not let a
  revoked token pass. A token that fails a check gets this code.
- A store can prune the record of a revoked token after the token
  expires. A store that prunes keeps the greatest pruned expiry as a
  cutoff. It refuses each token that expires at or before the cutoff.
- A correction of the clock within the margin used to prune a record
  keeps its expiry at or before the corrected time. When the clock falls
  below the cutoff, unrelated tokens can also fail until the clock
  reaches it.

## Shutdown

- Before the gateway stops, it stops each read of an answer that the
  agent left. It waits for the stopped reads and for the calls of the
  [usage sink](model-usage.md#shutdown) that have started. It also waits
  for the refreshes, the retries of failed saves, the revocation saves,
  the [refusal reports](#login-refusals), and the calls of the
  [request hooks](request-hooks.md#shutdown) that have started.
- A failed save that waits for its retry gets one last attempt. When
  that attempt fails, the gateway drops the unsaved tokens and releases
  the right. It logs a warning with no login detail. When the provider
  already replaced the refresh token, the login then needs a new
  sign-in. A crash has the same result.
- A backend that serves the gateway stops its requests and its renewal
  before it stops the gateway. It keeps both stores, its usage sink, and
  its request hooks usable until the gateway has stopped.

## Guarantees of a store

Each login store and each revocation store gives these guarantees. The
file stores give them for one sidecar.

- The login store gives the rotation right of a login to one gateway at
  a time. This holds across every gateway that shares the store.
- Each login has its own rotation right. The right of one login never
  waits for the right of another login. A model login and a GitHub login
  with the same ID have separate rights.
- When a gateway stops a wait for a rotation right, the store releases
  any right that the wait took.
- A wait for the rotation right of a login that is gone reports the
  login as superseded. The gateway then treats the login as missing.
- The login store compares and writes a save in one step. It writes only
  while it holds the tokens that the save replaces. Otherwise, and when
  the login is gone, it writes nothing and reports the save as
  superseded.
- The login store reports a save as done only after the save is durable.
- After a failed save, the rotation right stays valid for another save.
- Each read of the login store returns all fields of the login from one
  saved version, with the latest saved tokens. This includes the reads
  under the rotation right.
- A backend that edits the settings of a login does not write back
  tokens that it read earlier. It changes only the settings, or it
  writes under the rotation right. Reason: a rotation can save new
  tokens between that read and the write.
- The login store never restores tokens that a save replaced, for
  example from a backup. Reason: the provider can already have spent
  that refresh token, and the login then needs a new sign-in.
- The login store keeps its reads available while a gateway holds the
  rotation right of a login. Reason: the gateway reads the login while it
  holds the right, also before each retry of a failed save.
- The login store returns from each
  [refusal report](#login-refusals), so that the shutdown can end.
- The revocation store reports a revocation as done only after the
  record is durable and each gateway of the store sees it.
- The revocation store refuses a revoked token until the token expires.
- A revocation store that prunes records keeps the cutoff of
  [The revocation store](#the-revocation-store).
- Neither store writes a login, a token, or a secret to a log or an
  error.

## The file stores

- The sidecar reads its settings, its credential files, and its
  revocation file once, at start.
- The sidecar does not start when a login of its settings fails a check.
  It checks the settings of each login before it opens the credential
  file of the login. So bad settings report the settings error first. A
  bad token value in a readable credential file reports the login store
  error.
- The file login store names each OAuth login and each GitHub login for
  renewal.
- The file login store logs a warning with no login detail for each
  refusal report.
- The sidecar prunes revocation records when it loads or updates its
  revocation file. Each record stays for at least
  `revocation_retention_seconds` seconds after its expiry. This private
  setting takes a nonnegative integer and defaults to `86400`, one day.
- The private settings can name a writable `revocations_file`. The
  default appends `.revocations.json` to the settings path. At each save,
  the file records digests, expiries, and the greatest pruned expiry.
- An existing cutoff still applies after an upgrade or an increase in
  `revocation_retention_seconds`.

## First sign-in

- The operator completes sign-in in a trusted environment and provisions
  the sidecar directly. API keys go in the sidecar's private settings.
- For a Claude OAuth login, sign in to Claude Code with the subscription.
  Transfer its access token, refresh token, and expiry from the trusted
  machine.
- For a Claude fixed token, run `claude setup-token` on the trusted
  machine. Put the token that it prints in the private settings of the
  sidecar. When the token stops working, replace it with a new token.
  Then restart the sidecar.
- For ChatGPT, complete `codex login` on the trusted machine. Transfer the
  access and refresh tokens and set the login's `account_id` to the
  ChatGPT account ID. Use the access token expiry from its `exp` claim
  and convert seconds to milliseconds.
- For GitHub, complete user authorization for a GitHub App with expiring
  user tokens enabled. Install the access and refresh tokens and expiry.
  Give the sidecar the client ID and secret of the app that issued them.
- Store each OAuth login in its own private file. Run the sidecar as the
  sole owner of rotation for that grant. Stop the sidecar before replacing
  the file after a new sign-in.
- A backend that supplies its own login store puts the same values in
  that store. The gateways that share the store are then the sole owners
  of rotation for each grant.
- The [sidecar README](../crates/runner-sidecar/README.md) gives the
  settings and credential file formats.
