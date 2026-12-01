# runner-sidecar

The `agent-runner-sidecar` binary serves model and GitHub credentials
outside the runner's trust boundary. Embed the library to host the same
gateway or to sign turn tokens in a backend.

## Responsibilities

- Check Ed25519 turn tokens against configured public keys and login IDs.
- Forward Claude and Codex requests using the provider login.
- Refresh and save OAuth credentials for Claude, ChatGPT, and GitHub.

## What This Crate Does

The binary loads its listen address, public keys, and logins from private
settings. It serves HTTP so that deployments can terminate TLS at an
edge they control. The model gateway bases are `/v1/model/claude` and
`/v1/model/codex`. The runner uses `POST /v1/git/credential` for GitHub.
It uses `POST /v1/turn/revoke` when a turn ends. The sidecar retains revoked
token digests past expiry. See [Turn revocation](../../docs/credential-sidecar.md#turn-revocation)
for `revocation_retention_seconds`. Configure `revocations_file` when
the settings directory is read only.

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

## Quick Start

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

A login can override its model `upstream` or OAuth `refresh_url`.
Model OAuth accepts a `client_id` override for the grant that it holds.
Endpoints use HTTPS. Local fixtures can use HTTP on a numeric loopback
address. See the [provisioning instructions](../../docs/credential-sidecar.md#first-sign-in).

## Development

```bash
cargo test --locked -p runner-sidecar
```

### Key Code

- [Gateway](src/lib.rs) loads the settings and serves the gateway.
- [Token](src/token.rs) defines the signed format and validates claims.
- [OAuth](src/oauth/mod.rs) serializes and saves credential rotations.
- [Git client](src/git/client.rs) relays a runner request to the sidecar.
- [Revocation](src/revocation/mod.rs) persists the deny list and exposes the client.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Credential sidecar](../../docs/credential-sidecar.md)
