# runner-sidecar

The `agent-runner-sidecar` binary serves model and GitHub credentials
outside the runner's trust boundary. Embed the library to sign turn
tokens in a backend. A backend can also serve the same gateway in its
own server, with its own login store and revocation store.

## Responsibilities

- Check Ed25519 turn tokens against configured public keys and login IDs.
- Forward Claude and Codex requests using the provider login.
- Report the provider usage of the answers of the
  [metered routes](../../docs/model-usage.md#metered-routes) to an
  optional usage sink of the backend, for the logins that the sink
  meters.
- Ask the optional [request hooks](../../docs/request-hooks.md) of the
  backend whether each model and Git request can start, and tell them
  how it ended.
- Refresh and save OAuth credentials for Claude, ChatGPT, and GitHub. Each
  login has one refresh at a time across the gateways of a login store.
- Report each [lasting refusal](../../docs/sidecar-stores.md#login-refusals)
  of a login by its provider to the login store.
- Ask the revocation store whether each turn token can start a request.
- Keep the logins and the revocations of the binary in private files.

## What This Crate Does

The binary loads its listen address, public keys, and logins from private
settings. It serves HTTP so that deployments can terminate TLS at an
edge they control. The model gateway bases are `/v1/model/claude` and
`/v1/model/codex`. The runner uses `POST /v1/git/credential` for GitHub.
It uses `POST /v1/turn/revoke` when a turn ends. The sidecar retains revoked
token digests past expiry. See [The file stores](../../docs/sidecar-stores.md#the-file-stores)
for `revocation_retention_seconds`. Configure `revocations_file` when
the settings directory is read only. The binary writes its warnings and
its exit error to standard error. It writes no message below the warning
level, and no login detail. Under systemd, the journal keeps standard
error.

`Gateway::load` builds the gateway of the binary from its TOML settings,
with file stores that stay private to this crate. The gateway of the
binary has no usage sink and no request hooks. `Gateway::new` builds a
gateway from a `GatewaySettings`: the public keys by `kid`, a login
store, a revocation store, an optional usage sink, optional request
hooks, and the loopback switch `allow_loopback_upstreams`. It refuses
an empty key list, an empty `kid`, and a weak key. A gateway from
`Gateway::new` has no listen address, so `Gateway::listen` returns
`None`. The gateway reports its warnings through `tracing`, so an
embedding server collects them with its own subscriber. Each warning is
a fixed text with no field, and its target is `runner_sidecar::warning`.

Backends can use `runner_sidecar::token::sign` to issue a signed `tt1`
token. Use the prefix that matches the client and login kind.

| Client | Login kind | Prefix |
| --- | --- | --- |
| Claude | Subscription | `sk-ant-oat01-` |
| Claude | Anthropic API key | `sk-ant-api-` |
| Codex | OpenAI API key | `sk-` |
| Codex | ChatGPT sign-in | `sk-` |

Conductive's pinned [gateway token code](https://github.com/Firna-AI/conductive/blob/e3a55a956cc4ac78c3ceefcf4eb90dd2d3811292/worker/model-gateway/token.ts)
and [gateway documentation](https://github.com/Firna-AI/conductive/blob/e3a55a956cc4ac78c3ceefcf4eb90dd2d3811292/worker/model-gateway/README.md)
give the prefixes used by the agent programs.

### Stores

A backend implements `runner_sidecar::logins::LoginStore` and
`runner_sidecar::revocation::RevocationStore` with
`#[async_trait::async_trait]`. The records use `SensitiveString`,
`Agent`, and `Timestamp` from `runner-protocol`, and `Url` from `url`.
The tests keep a [login store](tests/support/stores/logins.rs) and a
[revocation store](tests/support/stores/revocations.rs) in memory. Each
store keeps the [guarantees of a store](../../docs/sidecar-stores.md#guarantees-of-a-store).

- `model_login` and `github_login` return one coherent record with its
  latest saved `Tokens`, or `None` for an unknown ID. The gateway calls
  them at each request, again for the final read after the request body
  arrives, and while it holds a lock. Keep them available while a
  gateway holds a lock.
- A `ModelLogin` holds an `agent`, an optional `upstream`, and a
  `ModelCredential`. The credential is an `ApiKey`, a `FixedToken`, or
  `OAuth` with `tokens`, the `account_id` of a ChatGPT login, and an
  optional `refresh_url` and `client_id`. A `GitHubLogin` holds `tokens`,
  `client_id`, `client_secret`, and an optional `refresh_url`. `None`
  takes the provider default, as in the TOML settings.
- A `FixedToken` is a Claude subscription token with no refresh token,
  such as the token that `claude setup-token` prints. Its turn tokens use
  the prefix `sk-ant-oat01-`, as for each Claude subscription. The
  gateway sends it in `Authorization: Bearer`, and keeps
  `anthropic-beta` unchanged. It never refreshes or renews a
  `FixedToken`, and never calls `lock_tokens` for it. A store does not
  name it in `renewable_logins`. After an upstream 401, the gateway
  answers HTTP 403 with `login_unavailable`.
- The gateway checks each login as it checks the TOML settings. An
  endpoint uses HTTPS, or HTTP on a numeric loopback address, with no
  user information, query, or fragment. Each API key, token, client
  secret, and `account_id` is non-empty printable ASCII with no spaces. A
  `client_id` is not empty. A ChatGPT login needs an `account_id`, and a
  Claude OAuth login has none. A `FixedToken` is valid for Claude only.
- `lock_tokens` waits for the rotation right of one `LoginId` and returns
  a `TokenLock`. Each `LoginId` has its own right, so a model ID and a
  GitHub ID with the same text never share one. Dropping the lock
  releases the right. The gateway drops a `lock_tokens` call when its
  60-second wait ends, so release any right that a dropped call took.
  Return `LoginStoreError::Superseded` when the login is gone. The
  gateway then treats the login as missing.
- `TokenLock::save(expected, tokens)` compares the saved tokens with
  `expected` and writes `tokens` in one atomic step. It returns `Ok` only
  after the new tokens are durable and each read returns them. When the
  saved tokens differ, or the login is gone, it writes nothing and
  returns `LoginStoreError::Superseded`. After
  `LoginStoreError::Unavailable`, the lock stays valid for another save.
- After `Unavailable`, the gateway keeps the lock and calls `save` again
  in the background, with a delay that grows to 30 seconds. It drops the
  lock after `Ok`, after `Superseded`, or when the login is gone.
- When the backend edits the settings of a login, change only the
  settings fields, or write under a `TokenLock`. Do not write back tokens
  that you read earlier.
- Do not restore tokens that a save replaced, for example from a backup.
- `Gateway::renew_logins` asks `renewable_logins` every 30 seconds. It
  renews each named login that is about to expire, also when no request
  uses it. The default of `renewable_logins` names no login. The gateway
  still needs `renew_logins`, as [Embed the gateway](#embed-the-gateway)
  says.
- The gateway calls `login_refused(id, refusal)` once for each
  [lasting refusal](../../docs/sidecar-stores.md#login-refusals) of a
  login, on a background task that `Gateway::finish` waits for. The
  answer never waits for the call. The default records nothing. When the
  login is gone, return `Ok` and not `Superseded`. When the call returns
  an error, the gateway logs a fixed warning. Return from each call, so
  that `finish` can return. The `LoginRefusal` gives the case:
  - `Unauthorized`: the provider answered HTTP 401 to a model request
    with an `ApiKey` or a `FixedToken`.
  - `UnauthorizedAfterRefresh`: the provider answered HTTP 401 again in
    the same request, after the gateway refreshed the `OAuth` login.
  - `RefreshRefused`: the token endpoint refused to refresh an `OAuth`
    login or a `GitHubLogin`, because its grant is bad.
- The `id` of `login_refused` names the login that the refused request or
  renewal read. A store that acts on the call gives a login a new ID when
  it replaces the credential or the settings of the login. A
  `TokenLock::save` keeps the ID.
  [Login refusals](../../docs/sidecar-stores.md#login-refusals) gives the
  reason.
- `permits` and `revoke` get a `VerifiedToken`. Its `claims()` give the
  signed claims, with the `turn_id` and the `exp`. Its `digest()` gives
  the unpadded base64url SHA-256 digest of the token. Its `checked_at()`
  gives the time of the check. It holds no token text.
- `permits` returns `false` for a revoked token until the token expires.
  It can also return `false` for a turn that has ended.
- `revoke` returns `Ok` only after the record is durable and each gateway
  of the store sees it.
- Return `LoginStoreError::Unavailable` when an operation cannot
  complete. Return `LoginStoreError::Superseded` when the login, or the
  tokens that a save expects, were replaced or removed.
- `LoginStoreError` and `RevocationStoreError` carry no detail. Log the
  detail in the store, with no login, token, or secret.

### Usage sink

A backend implements `runner_sidecar::usage::UsageSink` with
`#[async_trait::async_trait]` to receive the usage of the answers of the
metered routes.
It sets the sink in `GatewaySettings::usage`. Without a sink, the gateway
does not read the answers. The record uses `TurnId` and `Agent` from
`runner-protocol`. The tests keep a
[usage sink](tests/support/usage.rs) in memory.
[Model usage](../../docs/model-usage.md) gives the requirements of the
sink.

- A `ModelUsage` holds the `turn_id`, `login_id`, and `agent` of the
  verified turn token, and the `request_id` of its request. It also
  holds the `model` that the answer names,
  the counts in `tokens`, the price inputs `provider_usage`,
  `provider_tool_usage`, `service_tier`, and `web_searches`, and the
  `partial` flag.
- A `TokenUsage` holds `input`, `output`, `cache_read`, `cache_write`,
  and `cache_write_1h`. Each count is the number that the provider
  reports, or `None` when the answer does not report it.
  [The token counts](../../docs/model-usage.md#the-token-counts) gives
  the meaning of each count for Claude and for Codex.
- `provider_usage` is a `RawUsage`: the `usage` objects of the answer,
  merged by top-level key, as at most 16 KiB of JSON text. Read it with
  `RawUsage::as_str` and parse it with the JSON types of the backend.
  Each value stays as the provider wrote it. It carries each price input
  inside `usage`, such as the Claude web searches.
  [The raw usage](../../docs/model-usage.md#the-raw-usage) gives the
  merge and the limit.
- `provider_tool_usage` is a `RawUsage` of the `tool_usage` objects of a
  Codex answer, merged and limited as `provider_usage` is. It carries the
  price inputs of the hosted tools, such as the image generation tokens.
  It is `None` for Claude, and when the answer has no complete
  `tool_usage` object.
  [The raw tool usage](../../docs/model-usage.md#the-raw-tool-usage)
  gives the rules.
- `service_tier` and `web_searches` hold the Codex service tier and the
  number of Codex web searches. Both are `None` for Claude. When
  `provider_tool_usage` holds `web_search.num_requests`, a backend can
  use that count of billable searches in place of `web_searches`.
  [The Codex price inputs](../../docs/model-usage.md#the-codex-price-inputs)
  says how the gateway reads them.
- `partial` is `true` for a
  [partial answer](../../docs/model-usage.md#complete-and-partial-answers),
  for example when the answer ended early or `Gateway::finish` stopped
  its read. The fields then hold what the gateway could read.
- `UsageSink::meters(&self, login_id: &str) -> bool` names the logins
  that the sink meters. It returns `true` by default, so a sink that
  does not override it meters each login. The gateway calls it once for
  each successful answer of a metered route, with the `login_id` of the
  verified turn token, before the answer passes on. The answer waits
  for it, so it must return at once, with no input or output. For a login where it returns
  `false`, the gateway does not read the answer and calls no `record`.
  It cancels the upstream request when the agent closes the connection,
  as without a sink.
- For a login that the sink meters, the gateway calls `record` once for
  each successful answer of a
  [metered route](../../docs/model-usage.md#metered-routes), when the
  answer ends. When the agent closes the connection first, the gateway
  reads and drops the rest of the answer. It calls `record` at the end
  of the answer, or when `Gateway::finish` stops the read. The call runs
  on a background task that `Gateway::finish` waits for. The answer
  never waits for `record`.
- The gateway does not retry a failed call, so the sink keeps the
  durability of its records. Return from each call, so that `finish` can
  return.
- `UsageSinkError` carries no detail. Log the detail in the sink, with no
  login, token, or secret.
- `ModelUsage` and `TokenUsage` are `#[non_exhaustive]`, so a new field
  does not break a backend. A backend cannot build them with a struct
  literal. In a test, call `ModelUsage::new` or `TokenUsage::default`,
  then set the fields.

### Request hooks

A backend implements `runner_sidecar::hooks::RequestHooks` with
`#[async_trait::async_trait]` to decide on each model and Git request of
a turn before the gateway forwards it. It sets the hooks in
`GatewaySettings::hooks`. Without hooks, the gateway admits each request
that passes its checks. [Request hooks](../../docs/request-hooks.md)
gives the requirements.

- `start` gets a `RequestStart` after the checks of the gateway and
  before the final read of the login: the `id`, the verified `claims`,
  the `route`, and the `body` exactly as the upstream gets it. It returns
  `Ok(())` to admit the request, or a `RequestRefusal`: `Refused` gives
  HTTP 403 with `request_refused`, `Busy` gives HTTP 429 with
  `request_busy` and no `retry-after`, and `Unavailable` gives HTTP 503
  with `request_check_unavailable`. A `start` that panics gives the
  answer of `Unavailable`.
- `start` runs on a background task, so it runs to its end also when the
  agent leaves the request. The request waits for its result.
- `end` gets a `RequestEnd` once for each admitted request, after `start`
  returned, on a background task. The answer never waits for it. It
  holds the `id`, the `status` of the answer of the gateway or `None`
  when the request ended with no answer, and `records_usage`.
- `records_usage` is `true` only when the usage sink gets a record of the
  answer. That record carries the same ID in `ModelUsage::request_id`.
  It can reach the sink before or after `end`.
- `Route` names the route, and `Route::metered` says whether its answers
  give usage records. `RequestId` is a random version 4 UUID, and its
  `Display` gives the hyphenated lower-case form.
- The hooks get no token and no secret. Keep no copy of the body after
  `start` returns, and write no part of it to a log or an error. Return
  from each call, because `Gateway::finish` waits for each started call.
- `RequestStart`, `RequestEnd`, `RequestRefusal`, and `Route` are
  `#[non_exhaustive]`. In a test, build the values with
  `RequestStart::new`, `RequestEnd::new`, and `RequestId::from_u128`.

### Upstream addresses

A gateway from `Gateway::new` refuses loopback, private, link-local,
shared, unique-local, unspecified, and multicast addresses, also in the
IPv4-mapped IPv6 form.
[Upstream addresses](../../docs/upstream-addresses.md) gives the rule and
the ranges.

- `GatewaySettings::allow_loopback_upstreams` is a `bool`. Set it to
  `false` in production. `true` lets the gateway also connect to
  loopback addresses, for development and tests. The other kinds stay
  refused.
- The gateway resolves each host name itself, and connects only to the
  permitted addresses of the name. It checks a host that is an IP
  address before the request. The same holds for the token endpoint of
  each refresh.
- A model request to a refused upstream gets HTTP 403 with
  `model_upstream_refused`, and makes no upstream call. A refused token
  endpoint fails the refresh, so the request gets `login_unavailable`.
- `Gateway::load` and the sidecar binary make no address check.

## Quick Start

### Run the sidecar

Save this example as `sidecar.toml` in a directory accessible only to the
sidecar user. Replace the public key with the 32 raw Ed25519 public-key
bytes encoded as unpadded base64url. Replace the example provider API
key with the login for the `claude-key` ID.

```toml
listen = "127.0.0.1:8765"

[keys]
issuer = "<base64url public key>"

[[logins]]
id = "claude-key"
agent = "claude"
kind = "api-key"
api_key = "<Anthropic API key>"
```

```bash
chmod 600 sidecar.toml
cargo run --locked -p runner-sidecar --bin agent-runner-sidecar -- --config sidecar.toml
```

For an OAuth login, set `kind = "token"` and `token_file` in place of
`api_key`. A ChatGPT login also needs `account_id`. Use
`[[github_logins]]` entries with `id`, `token_file`, `client_id`, and
`client_secret` for GitHub. Each credential file is JSON with
`access_token`, `refresh_token`, and `expires_at` in Unix milliseconds.
Give the files mode 0600 and use paths relative to the settings file or
absolute paths. The sidecar replaces these files as credentials rotate.

For a Claude subscription token with no refresh token, such as the token
that `claude setup-token` prints, set `fixed_token` in place of
`api_key`:

```toml
[[logins]]
id = "claude-subscription"
agent = "claude"
kind = "token"
fixed_token = "<token from claude setup-token>"
```

`fixed_token` needs `agent = "claude"` and `kind = "token"`. It allows
`upstream`. It excludes `api_key`, `token_file`, `account_id`,
`refresh_url`, and `client_id`. Its value is non-empty printable ASCII
with no spaces. The sidecar does not start when a login breaks one of
these rules. A fixed token has no credential file. The sidecar reads its
settings once, at start, so restart it after you replace the token.

A login can override its model `upstream` or OAuth `refresh_url`.
Model OAuth accepts a `client_id` override for the grant that it holds.
Endpoints use HTTPS. Local fixtures can use HTTP on a numeric loopback
address. See the [provisioning instructions](../../docs/sidecar-stores.md#first-sign-in).

### Embed the gateway

This backend serves the gateway under `/gateway` beside its own routes.
It supplies a login store and a revocation store, as [Stores](#stores)
says. Its `usage` argument is a [usage sink](#usage-sink), or `None` for
no usage records. Its `hooks` argument is the
[request hooks](#request-hooks), or `None` to admit each request. It
sets `allow_loopback_upstreams` to `false`. Set it to `true` only for
development and tests, as [Upstream addresses](#upstream-addresses)
says.

```rust
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use ed25519_dalek::VerifyingKey;
use runner_sidecar::hooks::RequestHooks;
use runner_sidecar::logins::LoginStore;
use runner_sidecar::revocation::RevocationStore;
use runner_sidecar::usage::UsageSink;
use runner_sidecar::{Gateway, GatewaySettings};
use tokio::net::TcpListener;

async fn serve(
    key: VerifyingKey,
    logins: Arc<dyn LoginStore>,
    revocations: Arc<dyn RevocationStore>,
    usage: Option<Arc<dyn UsageSink>>,
    hooks: Option<Arc<dyn RequestHooks>>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<(), Box<dyn std::error::Error>> {
    let gateway = Gateway::new(GatewaySettings {
        keys: BTreeMap::from([("2026-11".to_owned(), key)]),
        logins,
        revocations,
        usage,
        hooks,
        allow_loopback_upstreams: false,
    })?;
    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .nest("/gateway", gateway.router());
    let listener = TcpListener::bind("127.0.0.1:8080").await?;
    let server = axum::serve(listener, app).with_graceful_shutdown(shutdown);
    // When the server stops, the select also drops `renew_logins`.
    let served = tokio::select! {
        served = server => served,
        () = gateway.renew_logins() => Ok(()),
    };
    // The stores, the sink, and the hooks stay usable until `finish` returns.
    gateway.finish().await;
    served?;
    Ok(())
}
```

A Claude turn then gets `http://127.0.0.1:8080/gateway/v1/model/claude`
as its `gatewayUrl`, and `http://127.0.0.1:8080/gateway/v1/git/credential`
as its `gitCredentialUrl`. The runner builds the revoke URL from
`gatewayUrl`.

Run `renew_logins` beside the server, as the example does. It renews
idle logins until the caller drops it. Run it also when
`renewable_logins` names no login, because each tick also forgets the
rotation state of removed logins and expired rejection markers. Stop
serving and drop `renew_logins` before you call `finish`. `finish` stops
the reads of answers that the agent left. It waits for the started
refreshes, save retries, revocation saves, usage reports, refusal
reports, and request hook calls. It gives each failed save one last
attempt. Keep both stores, the usage sink, and the request hooks usable
until `finish` returns. `Gateway::serve` does
the same steps for one listener.

`Gateway::github_token(id)` gives the backend the current access token
of the GitHub login `id`, as a `SensitiveString`. Use it for the GitHub
requests of the backend outside a turn, for example to open a pull
request. When the token is expired or about to expire, the gateway first
refreshes the login and saves it, as for the Git credential route. Do
not refresh a GitHub login in the backend. When the login is unknown, or
when the gateway cannot read, refresh, or save it, the method returns
`runner_sidecar::error::LoginUnavailable`. The error carries no detail.
A refused grant also reaches `login_refused` of the login store. Finish
each call before you call `finish`.
[GitHub credentials](../../docs/credential-sidecar.md#github-credentials)
gives the requirements.

## Development

```bash
cargo test --locked -p runner-sidecar
```

The Cargo feature `test-support` adds
`Gateway::load_with_usage(path, usage)`, for tests only. It loads the
TOML settings and the file stores as `Gateway::load` does, and sets the
usage sink `usage`. The feature also adds
`Gateway::load_with_hooks(path, usage, hooks)`, which sets the request
hooks `hooks` and the optional usage sink `usage`. The crate's
integration tests turn the feature on. The metering tests use them with
the recording [usage sink](tests/support/usage.rs) of the tests, and the
hooks tests with the recording [request hooks](tests/support/hooks.rs).
The sidecar binary has no usage sink, no request hooks, and no setting
for them. Most integration tests of a gateway from `Gateway::new` set
`allow_loopback_upstreams` to `true`, because their upstreams run on
loopback. The tests of the address check also build gateways with
`false`.

The crate's `clippy.toml` forbids `tokio::spawn`, `tokio::task::spawn`,
`tokio::runtime::Handle::spawn`, and
`tokio::runtime::Handle::spawn_blocking`. Run detached gateway work on
the gateway task tracker, so that `Gateway::finish` waits for it. The
file allows `tokio::task::spawn_blocking` for a task that its caller
awaits in place. A test that needs a bare task marks it with
`#[expect(clippy::disallowed_methods, reason = "...")]`.

The file also forbids the `tracing` event and span macros. Log each
gateway warning through `Warning::log`, which logs a fixed text with no
value. A new warning gets a new variant of `Warning` with its own text.
The file repeats the TLS rules of the workspace `clippy.toml`, because
Clippy reads only the nearest file. Keep its TLS entries identical to
the workspace file.

### Key Code

- [Gateway](src/gateway.rs) builds the gateway from `GatewaySettings` or
  the TOML settings, gives the tests a TOML gateway with a usage sink or
  request hooks, serves its router, and gives a backend the fresh access
  token of a GitHub login.
- [Request hooks](src/hooks/request.rs) defines `RequestHooks`,
  `RequestStart`, `RequestEnd`, `RequestRefusal`, and `RequestId`.
- [Admission](src/hooks/admission.rs) runs the start call of each
  request on the gateway task tracker, and the end call of each admitted
  request.
- [Route](src/hooks/route.rs) defines `Route`, the allowlist of gateway
  routes.
- [Destination](src/destination.rs) holds the address rule of a gateway,
  and the resolver of its client, which keeps only the permitted
  addresses.
- [HTTP](src/http.rs) builds the HTTP clients of the crate, with the
  gateway client that checks each address.
- [Logins](src/logins.rs) defines the login records, `LoginRefusal`,
  `LoginStore`, and `TokenLock`.
- [Login checks](src/login_record.rs) checks each login that a store
  returns.
- [Rotation](src/oauth/rotation.rs) runs one refresh at a time for each
  login and saves it through the login store.
- [Save retry](src/oauth/retry.rs) retries a failed save in the
  background, and makes the last attempt at shutdown.
- [Refusal report](src/oauth/report.rs) sends each refusal report to the
  login store in the background, and logs a warning when the report
  fails.
- [Jobs](src/jobs.rs) tracks the work that `Gateway::finish` waits for.
- [Revocation](src/revocation/mod.rs) defines `RevocationStore` and
  `VerifiedToken`, and exposes the revoke client.
- [Revocation file](src/revocation/file.rs) keeps the deny list of the
  binary.
- [Usage](src/usage/mod.rs) defines `UsageSink`, `ModelUsage`,
  `TokenUsage`, `RawUsage`, and `UsageSinkError`.
- [Metered body](src/usage/body.rs) passes each frame of a successful
  metered answer on unchanged, reads the rest of an answer that the
  agent left, and reports its usage once on the gateway task tracker.
- [Warning](src/warning.rs) defines `Warning`, the fixed text of each
  gateway warning, and logs it with no value.
- [File logins](src/file_logins.rs) serves the logins and the credential
  files of the binary.
- [Token](src/token.rs) defines the signed format and validates claims.
- [Git client](src/git/client.rs) relays a runner request to the sidecar.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Credential sidecar](../../docs/credential-sidecar.md)
- [Sidecar stores](../../docs/sidecar-stores.md)
- [Model usage](../../docs/model-usage.md)
- [Request hooks](../../docs/request-hooks.md)
- [Upstream addresses](../../docs/upstream-addresses.md)
