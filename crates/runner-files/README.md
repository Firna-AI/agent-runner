# runner-files

`runner-files` implements the file service interfaces of `runner-core`.
An embedded runner can install the service in `Services::files`.

## Responsibilities

- Capture root trees, Git changes, bounded reads and diffs, and turn
  checkpoints.
- Watch roots with inotify on Linux or FSEvents on macOS. Poll a root
  every ten seconds when its native watch fails.
- Prepare the configured context and attachment folders and accept
  multipart uploads in thread order.
- Discover listening ports and skills when their runtime settings are on.

## What This Crate Does

`Files::new` takes the runner's `Settings`. `runner-core` masks display
fields, correlates refreshes, and assigns report revisions. Set
`files.context_folder` to prepare `.context/` in the first root. Set
`files.attachments_dir` to override the attachment store location.

With the `boat` feature, the service reattaches the native watches when
the [restore marker](../../docs/files-and-stats.md#the-boat-feature) appears.

`ports.enabled` enables Linux listening-port reports. `skills.enabled`
enables skill reports, reads, and Codex skill inputs. With `org-skills`, an
anonymous checkout provides sanitized skill copies for the agent drivers.
Each turn retains its own copy until the agent closes.

## Quick Start

```bash
cargo check --locked -p runner-files --features org-skills
```

## Development

```bash
cargo test --locked -p runner-files --all-features
```

### Key Code

- [File service](src/service.rs) configures captures, commands, and watches.
- [Git](src/git/mod.rs) resolves bases and inspects work trees.
- [Watch service](src/watch/mod.rs) coalesces native change notifications.
- [Skills](src/skills/mod.rs) supplies report entries and turn input paths.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Files and stats](../../docs/files-and-stats.md)
- [Optional reports](../../docs/optional-reports.md)
