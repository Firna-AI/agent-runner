# runner-update

This crate supplies signed self-update on Linux. Use `ReleaseUpdater` as
the `runner-core` update service when the host delegates release installs
to the runner.

## Responsibilities

- Verify Ed25519 manifests against the build's public keys.
- Reuse matching local parts, verify downloads, and stage complete releases.
- Verify the staged release again before activation and keep its predecessor.
- Confirm trial releases on `welcome` and roll them back after failed starts.

## What This Crate Does

Feed checks use HTTPS. An install-owner command copies staged files into a
private directory and verifies the copied bytes before changing `current`.
After an idle swap, the runner starts the new executable with the same
process ID and settings file.

Set `RUNNER_UPDATE_PUBLIC_KEYS` when building the CLI. Its value is a
short, comma-separated list of `keyId=base64` entries. Each value is the
standard base64 encoding of a raw 32-byte Ed25519 public key. Build with
both public keys during rotation. Builds without keys offer no updates.

## Quick Start

Use a trusted copy of the first build to set up an installation. As the
install owner, put a copy of `agent-runner` at `control/agent-runner` and
another at `releases/<version>/agent-runner` below the install root. Make
`current` a relative symlink to `releases/<version>`. Give the runner user
write access to `staged` and `status`. Give the install owner read access
to both directories. Keep `control`, `releases`, and `current` writable
only by the install owner. Isolate `status` from agent processes. The
install owner relies on `status` for the runner's handshake records.

```toml
[update]
enabled = true
root = "/opt/agent-runner"
feed_url = "https://releases.example.org/agent-runner"
confirm_seconds = 600
```

Use one install root per runner. The runner records accepted protocol
versions in `status/welcome.json` and trial confirmation in
`status/trial-confirmation.json`. Both files belong to the same trust
boundary as runner state. The first compatible `welcome` supplies the
information needed to stage a release. The install owner copies the
confirmation into its own trial record on apply.

```bash
agent-runner update check --config /etc/agent-runner/runner.toml
```

Configure the supervisor to run the following commands in order on Linux.
Use the install owner for `update apply --startup` and the runner user
for `run`.
Once `--startup` resolves the current release and any previous trial, a
failure to apply a replacement warns and leaves `current` available for
start. A disabled verifier also leaves `current` available.
Restart failed runs so the next apply can restore the previous release.

```bash
/opt/agent-runner/control/agent-runner update apply --startup --config /etc/agent-runner/runner.toml
/opt/agent-runner/current/agent-runner run --config /etc/agent-runner/runner.toml
```

A manual `update apply --config <file>` activates a release. The
supervisor's `--startup` records the attempt before it starts the active
executable. The fixed control copy can restore the predecessor after a
failed launch.

For an idle swap with a separate install owner, allow the runner user to
invoke the exact `update apply --startup` command above through
non-interactive `sudo`. Keep the control copy and settings file under the
install owner's control. Inherited stdio keeps staged releases for the
next host start because one pair of inherited descriptors serves one
connection.

## Development

```bash
cargo test --locked -p runner-update
```

### Key Code

- [Updater](src/updater.rs) implements the runner service and exposes the CLI operations.
- [Manifest](src/manifest.rs) verifies the signed payload and its build identity.
- [Activation](src/activation.rs) revalidates the staged files and manages rollback.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Updates](../../docs/updates.md)
