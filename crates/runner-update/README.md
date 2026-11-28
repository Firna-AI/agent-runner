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
write access to the `staged` directory. Give the install owner read access
to that directory and keep `control`, `releases`, and `current` writable
only by the install owner.

```toml
[update]
enabled = true
root = "/opt/agent-runner"
feed_url = "https://releases.example.org/agent-runner"
confirm_seconds = 600
```

Use one install root per runner. The runner records accepted protocol
versions and trial confirmations in `staged/welcome.json`. The first
compatible `welcome` supplies the information needed to stage a release.

```bash
agent-runner update check --config /etc/agent-runner/runner.toml
```

Configure the supervisor to run the following commands in order on Linux.
Use the install owner for `update apply` and the runner user for `run`.
A refusal to apply a staged release leaves `current` available for start.
Restart failed runs so the next apply can restore the previous release.

```bash
/opt/agent-runner/control/agent-runner update apply --config /etc/agent-runner/runner.toml
/opt/agent-runner/current/agent-runner run --config /etc/agent-runner/runner.toml
```

The fixed control copy can restore a release even when the active runner
cannot launch. For idle swaps with a separate install owner, allow the
runner user to invoke the exact `update apply` command above through
non-interactive `sudo`. Keep the control copy and settings file under the
install owner's control.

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
