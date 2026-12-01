# A guide for agents

This Rust workspace holds the agent runner, the backend receiver library,
and the credential sidecar. Crate source lives under `crates/`. The gate
lives under `xtask/`. The [architecture doc](docs/architecture.md) gives the
crate boundaries and links to the protocol docs.

Use the shared `futex-ai/skills` for general engineering procedures.

## Commands

- Build the workspace with `cargo build --locked --workspace --all-targets --all-features`.
- Run targeted tests with `cargo test --locked -p <crate> <test filter>`.
- Format with `cargo fmt --all`.
- Check format with `cargo fmt --all -- --check`.
- Run Clippy with `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`.
- Check changed Rust file lengths with `cargo xtask rust-file-length-lint`.
- Check all Rust file lengths with `cargo xtask rust-file-length-lint --all`.
- Build both binaries and check their versions with `cargo xtask smoke-test`.
- Run the full gate with `cargo xtask check`. It stops at the first failure.
  The order is locked Cargo metadata, format, Clippy with warnings denied,
  workspace tests, all Rust file lengths, and smoke test.

## CI

- CI runs `cargo xtask check` on pull requests and pushes to `main`.
- CI tests approved-command refusal outside delegation and runs the
  ignored containment and output tests in a `systemd-run --user --scope`
  with `Delegate=yes`. The delegated step requires writable cgroup v2
  delegation with `cgroup.kill`.
- Agent merges: off

## Repository rules

- TLS clients must verify certificates against trusted roots and verify server hostnames.
- Keep package names, identifiers, diagnostics, and error prefixes
  product-neutral. Exclude Conductive, Cloudflare, Durable Object, Worker,
  Boat, and E2B. The `boat` feature and its module are the exception.
- Keep each Rust file under `crates/` and `xtask/` at 300 lines or fewer.
  The changed-file check uses `origin/main` and includes staged, unstaged,
  and untracked files. The full gate uses `--all`.
- Unit tests must run without starting `claude` or `codex`, making network
  calls, or using a login. Each live test needs both the `live` Cargo
  feature gate and `#[ignore]`.
- Keep `runner-receiver` independent of `runner-core`, including through
  transitive dependencies.

## Review focus

- Events that are lost or delivered twice.
- Turns with no end or more than one end.
- Tokens or secret values in logs, `Debug` output, errors, or the state file.
- Real logins that reach an agent process.
- Downloaded releases that run before signature verification.
- Dependencies that break the direction in the architecture doc.
