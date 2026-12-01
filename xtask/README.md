# xtask

Use this developer CLI to run the same workspace gate that CI runs.

## Responsibilities

- Run the ordered Rust checks and tests.
- Enforce the 300-line cap under `crates/` and `xtask/`.
- Build and check both binaries without agent programs or logins.

## What This Crate Does

- `check` runs locked Cargo metadata, format, Clippy, workspace tests,
  file length, and smoke checks. It stops at the first failure.
- `rust-file-length-lint` checks Rust files changed from `origin/main`,
  including staged, unstaged, and untracked files. `--all` scans all Rust
  files under the source directories and works without Git metadata.
- `smoke-test` uses Cargo to build and run each binary. It checks that each
  prints its name and workspace version with `--version`.

## Quick Start

```bash
cargo xtask check
cargo xtask rust-file-length-lint
cargo xtask rust-file-length-lint --all
cargo xtask smoke-test
```

## Development

```bash
cargo test --locked -p xtask
```

### Key Code

- [src/check.rs](src/check.rs) runs the ordered gate.
- [src/file_length.rs](src/file_length.rs) selects and checks Rust files.
- [src/smoke.rs](src/smoke.rs) checks the two binaries.

### Related Docs

- [Repository commands](../AGENTS.md#commands)
- [Workspace architecture](../docs/architecture.md#crates)
