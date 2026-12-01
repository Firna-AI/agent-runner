# Sidecar backend stores

Status: Active. On branch `calummoore/agents-panel-agent-runner-sidecar-stores-ut3e`, no pull request yet. The pull request that completes the work deletes this plan, as the `plans` skill says.

A backend wants to serve the model gateway inside its own HTTP server. It
keeps many logins in its own database and runs several replicas. Today the
gateway loads its logins and its deny list only from files that one
process owns. This change adds the MIT license file, a typed constructor
for the gateway, a login store trait, and a revocation store trait. The
file stores stay the default, and the `agent-runner-sidecar` binary and its
TOML settings keep their behaviour. The change does not touch the runner,
the receiver, the transport, the turn token format, or the gateway routes.

Approval: Cal approved the four changes on 2026-12-01 through the
orchestrator of the consumer workspace. He also allowed this workspace to
merge its own pull request into `main` after the review.

Contract owners:

- [Credential sidecar](../docs/credential-sidecar.md).
- [Architecture](../docs/architecture.md#crates).
- The [sidecar README](../crates/runner-sidecar/README.md).

## Design

All calls in this section are my calls of 2026-12-01.

### Public API

- `Gateway::new(GatewaySettings) -> Result<Gateway, Error>` builds a
  gateway from typed settings. `GatewaySettings` holds `keys`, a
  `BTreeMap<String, ed25519_dalek::VerifyingKey>` by `kid`, `logins`, an
  `Arc<dyn LoginStore>`, and `revocations`, an
  `Arc<dyn RevocationStore>`. The keyring check of `Gateway::load` also
  applies: at least one key, no empty `kid`, no weak key.
- `Gateway::load(path)` stays. It builds the file stores from the TOML
  settings and calls the same code as `Gateway::new`.
- `Gateway::listen()` returns `Option<SocketAddr>`: the address of the
  settings file, or `None` for a gateway from `Gateway::new`. Reason: an
  embedded gateway has no listener of its own. Only the binary and the
  tests call it.
- `Gateway::router()` stays. `Gateway::renew_logins()` runs the idle
  renewal loop until the caller drops it. `Gateway::finish()` waits for
  the rotations that run. `Gateway::serve` composes the three, as today.
  Reason: an embedding backend runs its own server and still needs idle
  renewal and an orderly stop.
- New public module `runner_sidecar::logins`:
  - `LoginStore`, an `async_trait` with `model_login(&str)`,
    `github_login(&str)`, `lock_tokens(&LoginId)`, and
    `renewable_logins()`. The last has a default that returns no logins.
  - `TokenLock`, an `async_trait` with `save(&mut self, expected:
    &Tokens, tokens: &Tokens)`. Dropping the lock releases the rotation
    right. (Changed in review round 1, findings 1 and 4: `tokens()` is
    removed, and `save` names the tokens that it replaces.)
  - `LoginId`: `Model(String)` or `GitHub(String)`. Model and GitHub IDs
    are separate name spaces, as in the TOML settings.
  - `ModelLogin { agent, upstream, credential }` and `ModelCredential`:
    `ApiKey(SensitiveString)`, or `OAuth { tokens, account_id,
    refresh_url, client_id }`. The fields match the TOML login fields.
  - `GitHubLogin { tokens, client_id, client_secret, refresh_url }`.
  - `Tokens { access_token, refresh_token, expires_at }`, now with public
    fields. It moves from the private `oauth` module.
  - `LoginStoreError`, an enum with `Unavailable` and `Superseded`, and
    no detail. Reason: an error cannot then carry a login. The store logs
    its own detail. (Changed in review round 1, finding 1. It first was a
    unit error.)
- `runner_sidecar::revocation` gains:
  - `RevocationStore`, an `async_trait` with `permits(&VerifiedToken)
    -> Result<bool, RevocationStoreError>` and `revoke(&VerifiedToken)
    -> Result<(), RevocationStoreError>`.
  - `VerifiedToken`, the checked token: `claims()` with `turn_id`,
    `digest()` (the base64url SHA-256 of the token, as the deny-list file
    keeps it), and `checked_at()`. It replaces the crate-private
    `Verified`. It has no `Debug` and holds no token text.
  - `RevocationStoreError`, a unit error with no detail.
- The file stores stay crate-private. `Gateway::load` builds them.
  Reason: no consumer needs them, and a smaller public API is easier to
  keep stable.

### Logins

- The gateway reads each login from the store at each request. So a login
  can appear, change, or go while the gateway runs. The file store reads
  its files once at start, as today.
- An unknown login ID gets `turn_token_invalid`, as today: the `loginId`
  must name a login of that agent. A store error, or a record that fails
  the checks of the TOML settings, gets `login_unavailable`, the code of a
  failed refresh. The gateway logs a warning with no login detail.
- `Gateway::load` still checks every login at start and fails on an
  invalid one. One check function serves both paths.
- One refresh at a time for each login, in two layers:
  - In one gateway, a mutex for each `LoginId` serializes rotations, as
    today. Entries of logins with no rotation state are removed, so the
    map does not grow with logins that went away.
  - Across gateways, `LoginStore::lock_tokens` waits for and takes the one
    rotation right of the login. (Changed in review round 1: it no longer
    returns tokens.)
- Rotation order: take the local mutex, take the store lock, read the
  whole login again. When another holder already saved fresh tokens that
  differ from the rejected ones, use them and make no provider call.
  Otherwise refresh with the saved refresh token, then `TokenLock::save`,
  then use the new access token.
- When the save fails, the gateway keeps the new tokens and the store lock
  in memory, and retries the save in the background until it succeeds, the
  store reports it superseded, or the login is gone. It never refreshes
  again from the old refresh token while it holds the lock. (Changed in
  review round 1, finding 2. It first said "at the next use".)
- A rotation runs in a tracked task, so a cancelled request does not stop
  it. `finish()` waits for these tasks.
- Tokens compare by value, not by pointer, because each request reads a
  fresh copy from the store.
- Guarantees that move to the store implementer, for the docs:
  `lock_tokens` is exclusive across every gateway that shares the store.
  `save` returns `Ok` only after the save is durable, and only while the
  saved tokens equal `expected`. Reads return one coherent record with the
  latest saved tokens. No login value goes to a log or an error.
- Idle renewal asks `renewable_logins()` every 30 seconds and renews each
  OAuth login that it names, as today. The file store names all its OAuth
  logins.

### Revocation

- Model and Git requests call `RevocationStore::permits` after the token
  checks. `false` or an error refuses the request with
  `turn_token_invalid`. Reason: a token that fails a check gets that code
  today, and the gate must fail closed.
- The revoke route spawns `RevocationStore::revoke` in a task and waits
  for it, so a caller that disconnects does not stop the save. It answers
  HTTP 204 after `Ok`, and `revocation_unavailable` after an error, as
  today.
- The file store keeps its behaviour: the in-memory deny before the
  durable save, the pruning, the retention, the cutoff, and the file
  format. It uses `checked_at()` as the time of the check.
- Guarantees that move to the store implementer, for the docs: `revoke`
  returns `Ok` only after the record is durable and every gateway of the
  store sees it. `permits` returns `false` for a revoked token until the
  token expires. A store that prunes keeps the cutoff rule. A store can
  also return `false` for a turn that its records show as ended.

### Calls made during the implementation

My calls of 2026-12-01, after checks of the delegated work:

- `ModelCredential::OAuth` has `refresh_url: Option<Url>` and
  `client_id: Option<String>`, and `GitHubLogin` has
  `refresh_url: Option<Url>`. `None` uses the provider default, as the
  TOML settings do. Reason: a backend then needs no copy of provider
  constants.
- `ModelLogin::upstream` is `Option<Url>`, so that an explicit upstream
  stays distinct from the provider default. ChatGPT routing and the
  masking of upstream origins depend on that difference.
- `TokenLock::tokens()` is async and returns a `Result`, so that a
  database store can read under its lock. (Review round 1 removed the
  method. See the round 1 calls below.)
- A `githubLoginId` that the store does not hold keeps HTTP 403
  `login_unavailable`, as on `main`.
- The docs add one store guarantee: login reads stay available while a
  gateway holds the rotation right. Reason: the gateway reads the login
  while it holds the right, also before each save retry.
- `docs/credential-sidecar.md` passed 250 lines, so the logins, turn
  revocation, first sign-in, and the store rules moved to
  `docs/sidecar-stores.md`. Links in four follow-up items moved with them.

### Calls made in review round 1

My calls of 2026-12-01. The findings file of the branch holds each finding.

- Each OAuth use takes its routing and its tokens from one read of the
  login, made after the local wait. Under the rotation right the gateway
  reads the whole login again and refuses changed settings with
  `login_unavailable` (findings 1 and 4).
- `TokenLock::save(expected, tokens)` writes only while the saved tokens
  equal `expected`. `LoginStoreError` becomes an enum with `Unavailable`
  and `Superseded` (finding 1).
- A failed save is retried in the background, with a delay from 1 to 30
  seconds. A wait for the rotation right ends after 60 seconds with
  `login_unavailable`. At shutdown a pending save gets one last attempt,
  then the tokens are dropped with a warning, as on `main` (finding 2).
- One task tracker of the gateway holds rotations, save retries, and
  revocation saves. `Gateway::finish()` drains it (finding 3).
- The gateway keeps a digest and the expiry of a rejected access token,
  not the token (finding 6).
- `TokenLock::tokens()` is removed, because the gateway reads the whole
  login under the lock instead. The API is new in this branch, so no
  consumer uses it yet.

### Calls made in review round 2

My calls of 2026-12-01.

- Both credential kinds take their credential and upstream settings from
  one final read of the login after the request body arrives (finding 9).
- A rejection marker stays until its token expires, also after a save
  (finding 11).
- The sidecar binary writes warnings to standard error (finding 12).
- `lock_tokens` returns `Superseded` for a login that is gone.
- Settings are checked before the credential file opens (finding 15).
- Finding 8 was removed by its check. Finding 10 and the wider fix of
  finding 13 became follow-up items.

## Milestone 1: License file

Depends on: none

- [x] Add the MIT `LICENSE` file at the repository root, with the holder
      of the workspace `authors` field.

## Milestone 2: Store traits and the typed gateway

Depends on: none

The code of the three library changes. They share the gateway state, so
one implementor builds them together.

- [x] Add `runner_sidecar::logins` with the public API above. Move the
      file login store behind `LoginStore`.
- [x] Read logins from the store at each request. Keep one rotation at a
      time across gateways through `lock_tokens`.
- [x] Add `RevocationStore` and `VerifiedToken`. Move the deny-list file
      behind `RevocationStore`.
- [x] Add `Gateway::new`, `GatewaySettings`, `renew_logins`, and `finish`.
      Change `listen()` to return an `Option`. Keep `Gateway::load`.
- [x] Tests with in-memory fake stores over loopback HTTP: a rotation
      saved through the store, a login added and removed at run time, two
      gateways that share one login store and refresh once, two gateways
      that share one revocation store, and a turn that the store reports
      as ended. Keep the existing tests green.

## Milestone 3: Documentation

Depends on: 2

- [x] Update `docs/credential-sidecar.md` with the store requirements and
      the guarantees that move to the store implementer. Split the doc
      into linked pages, because it passes 250 lines.
- [x] Update `docs/architecture.md` and `docs/deployment.md` where they
      change.
- [x] Update `crates/runner-sidecar/README.md`: embedding, the stores, and
      the key code.

## Milestone 4: Verification, commit, review, and pull request

Depends on: every other milestone

- [x] Run the targeted tests and the complete gate named in `AGENTS.md`.
      Log: `.context/sidecar-backend-stores/gate/combined.log`.
- [x] Commit with Conventional Commits and push the branch.
- [x] Review the complete local diff against `origin/main` with the
      `implementation-review` skill after the push. Report the findings,
      then apply the fix rule: fix the `fix now` findings, record
      follow-up items under `plans/follow-ups/` for the rest, re-review
      once, and report.
      Findings file: `.context/reviews/calummoore/agents-panel-agent-runner-sidecar-stores-ut3e/findings.md`.
- [ ] Delete this plan when the `plans` skill says, under "Deleting the
      plan".
- [ ] Open the pull request. Its description gives the decisions and the
      design calls of this plan with their dates, a permalink to this plan,
      and the follow-up items that the change adds.
- [ ] Wait for CI to pass, then merge the pull request into `main`.
