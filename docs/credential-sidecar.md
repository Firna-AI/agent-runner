# Credential sidecar

This doc holds the requirements and the decisions in force for the
credential sidecar and the gateway that it serves. It covers the sidecar,
the turn credential, the turn token, the gateway routes, the logins, the
runner side, GitHub credentials, and the accepted risks. The terms are
those of the [architecture doc](architecture.md#terms).

The runner takes a gateway URL and a turn token for each turn. The
sidecar holds the real logins, refreshes their OAuth tokens, and swaps the
turn token for the login on each model request (Decision 4). Reason: the
agent and its tools can then never read a login.

## Where the sidecar runs

- The sidecar runs outside the trust boundary of the agents: in another
  container, as another user, or on another host. Reason: a process of the
  agent user can read each file of that user.
- The sidecar reads its logins and its public keys from its own settings
  and store. The agent user cannot read them. The `listen` setting names
  the address of the gateway.
- The updater of the runner never replaces the sidecar. Reason: another
  owner runs it.
- A backend can serve the same gateway. It then meets each requirement of
  this doc. It can also check that the turn of each request still runs.

## The turn credential

The `credential` of each `turn` command holds these fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `gatewayUrl` | string | The model [gateway base URL](#gateway-routes) for the agent of the turn. |
| `token` | string | The turn token. |
| `loginKind` | string | `token` or `api-key`. |
| `account` | object | For a Codex `token` login only: `accountId`, and optional `email`, `planType`, and `userId`. |
| `promptCacheTtl` | string | Optional, for Claude only. The one value is `1h`. |
| `gitCredentialUrl` | string | Optional. The route of [GitHub credentials](#github-credentials). |

```json
{"gatewayUrl":"https://gateway.internal/v1/model/claude",
 "token":"sk-ant-oat01-tt1.<claims>.<signature>",
 "loginKind":"token"}
```

- Both URLs must form valid HTTP request targets. They use HTTP or HTTPS
  on any host and omit user information and queries. The runner ignores
  fragments. HTTPS connections verify certificates against trusted roots
  and verify server hostnames.
- No command carries a real login. The `account` fields are public claims,
  not a login.
- The runner keeps the token in memory and in the private files that
  [The runner side](#the-runner-side) names. The state file never holds
  it.
- The runner adds each token to the output filter, as
  [The output filter](secrets.md#the-output-filter) says.
- The token of the `turn` command stays for the whole turn. A `message`
  carries no credential.

## The turn token

The backend signs each turn token with an Ed25519 key. The sidecar checks
it with no call to the backend. Reason: the sidecar then needs no
connection to the backend for each request.

- A token is its prefix, `tt1.`, the claims, a dot, and the signature.
- The prefix is the prefix of a real login of its kind:

  | Login | Prefix |
  | --- | --- |
  | Claude subscription token | `sk-ant-oat01-` |
  | Anthropic API key | `sk-ant-api-` |
  | OpenAI API key or ChatGPT sign-in | `sk-` |

- The claims are the base64url text, with no padding, of a UTF-8 JSON
  object.
- The signature is the base64url text, with no padding, of the Ed25519
  signature of the ASCII bytes before the last dot. So the signature
  covers the prefix.

| Claim | Type | Meaning |
| --- | --- | --- |
| `kid` | string | The ID of the public key that checks the signature. |
| `agent` | string | `claude` or `codex`. |
| `loginId` | string | The login that the sidecar adds to each request. |
| `turnId` | string | The turn, for the logs of the sidecar. |
| `exp` | date | The expiry. |
| `githubLoginId` | string | Optional. The GitHub login of the turn. |

```json
{"kid":"2026-11","agent":"claude","loginId":"login-ada",
 "turnId":"turn-3","exp":1795791600000}
```

- The `keys` setting of the sidecar lists each public key with its `kid`.
  Two keys at a time allow a rotation.
- The backend sets the expiry of each token. It sets an expiry that
  covers the longest turn that it allows. A turn that outlives its token
  gets no further model answer.

## Checks of each request

- At each request, the sidecar checks the form of the token, the
  signature with the key of `kid`, and the expiry. Model and Git requests
  also check the turn revocation list.
- The agent of the route must be the `agent` of the claims. The `loginId`
  must name a login of that agent. The prefix must be the prefix of the
  kind of that login.
- A token that fails a check gets the code `turn_token_invalid`. The
  status is HTTP 401, but HTTP 403 on the ChatGPT routes. Reason: a
  ChatGPT 401 makes Codex try to renew its placeholder login.
- A token comes only in a header, never in the path or the query of the
  URL. Reason: logs keep the URL of each request.

  | Login | Turn token header | Header of the real login |
  | --- | --- | --- |
  | Claude subscription token | `Authorization: Bearer` | `Authorization: Bearer` |
  | Anthropic API key | `x-api-key` or `Authorization: Bearer` | `x-api-key` |
  | OpenAI API key or ChatGPT sign-in | `Authorization: Bearer` | `Authorization: Bearer` |

- An expired or revoked token starts no new model or Git request.
  A request authorized before expiry or revocation runs to its end.

## Gateway routes

The `agent-runner` binary requires the path of `gatewayUrl` to end in
`/v1/model/claude` or `/v1/model/codex`, with optional trailing slashes.
It uses that suffix to build the revoke URL before it starts an agent.
The sidecar forwards only these routes relative to those bases:

| Agent and login | Method and route | Upstream base |
| --- | --- | --- |
| Claude | `POST /v1/messages`, `POST /v1/messages/count_tokens` | `https://api.anthropic.com` |
| Codex, API key | `POST /responses` | `https://api.openai.com/v1` |
| Codex, ChatGPT sign-in | `GET /backend-api/wham/config/bundle`, `GET /backend-api/wham/accounts/check`, `GET /backend-api/codex/models` | `https://chatgpt.com` |
| Codex, ChatGPT sign-in | `POST /backend-api/codex/responses` | The backend origin that OpenAI selects, or `https://chatgpt.com` |

- A login can name its own upstream base in place of the provider API.
- Upstream requests use HTTPS, with HTTP allowed on numeric loopback
  addresses for local testing. The sidecar follows no redirects.
- The sidecar serves the model routes above, the
  [Git credential route](#github-credentials), and the
  [turn revoke route](#turn-revocation). It refuses other routes, methods,
  and WebSocket upgrades without an upstream call. Codex uses HTTP streaming.
- On the Claude routes, the sidecar refuses a request without the markers
  of the `claude` program, with HTTP 403 and `model_client_not_allowed`.
  The markers are the item `claude-code-20250219` of `anthropic-beta`,
  and a `User-Agent` that starts with `claude-cli/`. Reason: a process with
  no key of its own can find the profile of Claude. The check is no
  security boundary.
- On the Codex model upload routes, the sidecar refuses these bodies with HTTP
  400 and `model_request_refused`:
  - a body that is not one JSON object
  - a body with a content encoding
  - a body with a top-level `background` value other than `false`
- Reason: a background response runs on after its connection closes.
- A request body holds at most 100,000,000 bytes. A larger body gets
  HTTP 413.
- The sidecar forwards only allowed request headers. For Claude, these
  are fixed names and the patterns `anthropic-*`, `x-claude-code-*`, and
  `x-stainless-*`. It never forwards a credential or a cookie of the
  request.
- For an Anthropic API key, the sidecar removes only `oauth-2025-04-20`
  from `anthropic-beta`.
- For a ChatGPT sign-in, the sidecar sets `chatgpt-account-id` to the
  account of the login. It follows the account routing that OpenAI gives,
  and removes the routed origins from the account check answer. So Codex
  stays on the gateway.
- The sidecar sends back only allowed response headers, with no cookie.
  It masks provider credentials in those headers and in error bodies.
  For OAuth, it masks both the access token and the refresh token.
- Request bodies and successful response bodies pass unchanged. An
  answer streams as it arrives. When the agent program closes its
  connection, the sidecar cancels the upstream request.
- The sidecar adds no model filter, no rate limit, and no limit on an
  answer. Reason: subagents send requests in parallel, and agents choose
  their own models.
- The sidecar keeps no copy of a request or an answer. It writes no body
  and no header value to a log.

## Turn revocation

- At turn end the runner sends `POST /v1/turn/revoke` with the turn token
  in `Authorization: Bearer` and an empty body. It replaces the model base
  suffix of `gatewayUrl` with the revoke path on the same origin.
- The runner attempts the call before publishing the terminal event when
  it has a usable gateway URL and the token. A failed call still lets the
  turn end.
- The sidecar checks the signature and expiry and records the token's
  SHA-256 digest and expiry. It replies with HTTP 204 after saving the
  record. A repeated call for the same unexpired token can also return
  204. Revocation only removes access and makes no provider call.
- The sidecar prunes entries when it loads or updates the deny list.
  Each entry stays for at least `revocation_retention_seconds` seconds
  after its expiry. This private setting takes a nonnegative integer and
  defaults to `86400`, one day.
- The private settings can name a writable `revocations_file`. The
  default appends `.revocations.json` to the settings path. At each save,
  the file records digests, expiries, and the greatest pruned expiry.
- The sidecar uses its greatest pruned expiry as a cutoff and refuses
  tokens that expire at or before it. A correction within the margin used
  to prune an entry keeps its expiry at or before the corrected time.
  When the clock falls below the cutoff, unrelated tokens can also fail
  until the clock reaches it. An existing cutoff still applies after an
  upgrade or an increase in the setting.

## Logins

- Each login has an ID, an agent, a kind, and an upstream.
- An OAuth login is a Claude subscription token or a ChatGPT sign-in.
- The sidecar refreshes each OAuth login before it expires. It saves each
  rotated refresh token before it uses the new access token. Each login
  has one refresh at a time.
- The sidecar never passes an upstream 401 of an OAuth login on. It
  refreshes the login once, and answers HTTP 502 with
  `model_upstream_unavailable`, so that the agent program sends the
  request again. Reason: a 401 makes the agent program try to renew its
  own placeholder.
- A failed refresh gets HTTP 403 with `login_unavailable`.
- After a refresh, a body-less `GET` can replay once. A model upload goes
  to the upstream once.

### First sign-in

- The operator completes sign-in in a trusted environment and provisions
  the sidecar directly. API keys go in the sidecar's private settings.
- For Claude, sign in to Claude Code with the subscription and transfer
  its access token, refresh token, and expiry from the trusted login store.
  A standalone token from `claude setup-token` supplies no refresh token.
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
- The [sidecar README](../crates/runner-sidecar/README.md) gives the
  settings and credential file formats.

## The runner side

- The runner gives Claude the gateway URL and the turn token in a private
  profile folder for each agent process. The folders have mode 0700, and
  the credentials file has mode 0600.
- The runner puts no gateway URL, token, proxy, or certificate setting in
  the environment or the flag settings of Claude. Reason: Claude copies
  its environment and its settings into each process that it starts, but
  not its profile.
- The runner makes Claude ask for a prompt cache of 1 hour for a `token`
  login, and when `promptCacheTtl` is `1h`. Reason: from a profile,
  Claude cannot tell that a subscription is behind the token.
- For a Codex API key, the gateway URL goes in the model provider
  settings. The token goes in the login request on standard input, and
  Codex keeps it only in memory.
- For a ChatGPT sign-in, the runner writes a login file in a private home
  of the thread. The file holds the turn token as the access token, a
  placeholder refresh token, and the public `account` claims. The file
  has mode 0600, and the home has mode 0700.
- A ChatGPT rule that moves Codex off the gateway fails the turn.
- The runner removes each profile folder and login file when its agent
  process exits, also after Stop or a failed start. Before its first
  connection, it removes each such file that a crash left.
- `agent-runner measure` is the one path that uses a real login. It takes
  the login from a developer on standard input, and sends one prompt to
  the provider. No turn uses this path.

## GitHub credentials

- The sidecar owns the GitHub logins. It refreshes each one before it
  expires.
- With `gitCredentialUrl`, Git in each agent process of the turn gets the
  credential helper `agent-runner git-credential` for `https://github.com`.
- The helper asks the runner over the private socket of
  [the runner server](secrets.md#the-runner-server). The runner calls
  `gitCredentialUrl` with the turn token.
- The Git route checks the turn token as a model route does, for either
  agent. It answers with a fresh token of the login that `githubLoginId`
  names. Send a bearer-authenticated `POST /v1/git/credential`. The reply
  is JSON with a `token` field. A turn token with no `githubLoginId` gets
  HTTP 204.
- Without `gitCredentialUrl`, and after the end of the turn, the helper
  gives Git no credential.
- `agent-runner git-credential token` prints only the token, for the
  GitHub CLI.

## Accepted risks

- Each process of the agent user can read the turn token of a running
  turn. It can then spend the login through the gateway while the token
  works.
- A lost revoke call leaves a copied turn token usable until its expiry.
  This includes a runner crash before the call, since restart recovery
  has no token.
- A settings file of the repository, such as `.claude/settings.json`, can
  send the model requests of Claude and the turn token to another
  address.
- The marker check passes each request of the `claude` program. So a
  process that runs that program with no key of its own spends the login
  of the turn.
- Each process of the agent user can get the GitHub token of a running
  turn. A copy works until GitHub expires it.
- The public account claims of a ChatGPT sign-in reach the machine of
  the runner.
- A holder of a private signing key of the backend can sign tokens for
  each login of the sidecar, until the sidecar drops that key.
