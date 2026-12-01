# Updates

This doc holds the requirements and the decisions in force for releases
and self-update. It covers the releases, the signed manifest, the keys,
the checks, the apply step, the rollback, the idle swap, the off switch,
and the risks. The terms are those of the
[architecture doc](architecture.md#terms).

A runner installs only a release that the builder signed. The runner
checks the signed manifest against the keys of its build before any
downloaded code runs. A setting turns self-update off (Decision 7).
Self-update runs only on Linux (Decision 8).

## Releases

- A release is one version of the runner for one target and one feature
  set. The target is a Rust target triple, such as
  `x86_64-unknown-linux-musl`.
- The feature set is the sorted list of all Cargo features enabled for
  the `agent-runner` build. Its name joins the features with `+`, or is
  `base` for an empty list.
- Each feature set is a separate build. Reason: a Cargo feature changes
  the code.
- Each builder publishes its own builds on its own feed, signed with its
  own keys.
- The `update.feed_url` setting names the feed. The manifest of a build is
  at the feed URL, then `/<target>/<feature set name>/manifest.json`.
- A release holds the `agent-runner` program. It can also hold the
  `claude` and `codex` programs, as parts with those names.
- A runner uses the agent program of its release only when the settings
  give no path for that agent.
- The updater never replaces the sidecar. Reason: another owner runs it,
  outside the trust boundary of the agents.

## The signed manifest

The manifest file holds the payload and its signatures:

| Field | Type | Meaning |
| --- | --- | --- |
| `payload` | string | The standard base64 text of the manifest bytes. |
| `signatures` | array | Each signature, with `keyId` and `signature`, the standard base64 text of an Ed25519 signature of the payload bytes. |

The payload is a JSON object with these fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `version` | string | The release version, a semantic version. |
| `protocolVersion` | integer | The protocol version of the release. |
| `target` | string | The target of the build. |
| `features` | array | The feature set of the build. |
| `parts` | array | Each part, with `name`, `url`, `sha256`, and `sizeBytes`. |

```json
{"version":"1.4.0","protocolVersion":1,
 "target":"x86_64-unknown-linux-musl","features":["boat"],
 "parts":[{"name":"agent-runner","url":"agent-runner",
  "sha256":"9f2c...","sizeBytes":18874368}]}
```

- The signature covers the exact payload bytes. So it covers the version,
  the protocol version, the target, the feature set, and the digest of
  each part.
- A part `url` is relative to the manifest URL, or an absolute HTTPS URL.
- `sha256` is the lowercase hex SHA-256 digest of the part.

## The keys of the build

- Each build holds the public keys of its builder as a short list, with a
  key ID each. Reason: only the builder then chooses the code that a
  runner installs. A key in the settings would let a writer of the
  settings install code.
- A list of two keys allows a rotation. The builder adds the new key to a
  release, then signs later releases with it.
- No setting and no command changes the list.
- A build with an empty list has self-update off.

## Checks

- The runner checks the feed at its start, every 10 minutes, and for each
  `update.check` command.
- A manifest with the running version offers no update.
- Before any downloaded code runs, the runner refuses a release when one
  of these holds:
  - No signature verifies with a key of the build.
  - The `target` or the `features` differ from those of the running
    build.
  - The `version` is lower than the running version.
  - The `protocolVersion` is not in the `acceptedProtocolVersions` of the
    last `welcome`.
  - A part does not match its `sha256` or its `sizeBytes`.
  - The release failed to start before.
- A refusal changes nothing. The runner sends `runner.warning` with the
  code `update_refused`.
- The runner never runs a downloaded file to learn about a release. It
  reads only the signed manifest.
- A failed check or download changes nothing, and the next check tries
  again. The runner sends `runner.warning` with the code `update_failed`.

## Download and apply

- An update downloads only the parts whose digest differs from the
  running release.
- A download never changes the files of the running release. A part
  joins the staged release only after its whole download and its digest
  check.
- A start never waits for a download.
- `agent-runner update check` checks the feed now and stages a newer
  release.
- `agent-runner update apply` makes the newest staged release active. It
  runs as the owner of the install folder, the `update.root` setting.
- The apply step checks the signature and each digest again. Reason: a
  process of the agent user can change a staged file after the first
  check.
- The active release is in the `current` folder of the install folder.
  Before copying a release, the install owner removes obsolete installed
  versions and keeps the active release and its rollback target.
- The runner removes complete staged releases at or below `current` and
  those that failed to start. It keeps downloads in progress.
- The runner service runs `agent-runner update apply --startup` before
  launching the active release.
- Startup apply requires the apply lock, a readable `current` pointer,
  and resolution of any previous trial. After those steps, a failure to
  prepare or activate a replacement logs a warning and keeps the active
  release.
- The deployment lets the runner run the apply step as the owner of the
  install folder. An example is a sudo rule for that one command. The
  idle swap uses it.
- The signed manifest protects only an install folder that agent
  processes cannot write.

## Rollback

- A new release writes its trial ID to `status/trial-confirmation.json`
  at its first `welcome`. The install owner uses this file as the sole
  confirmation receipt and saves a matching confirmation in its own
  trial record on the next apply. A missing, unreadable, malformed, or
  mismatched receipt counts as absent. `status/welcome.json` holds the
  accepted protocol versions.
- A new release that exits at its start counts as a failed start.
- A new release that gets no `welcome` within `update.confirm_seconds`
  also counts as a failed start, and exits. The default is 600 seconds.
  Such a release has no turn to lose, because turns come only after a
  `welcome`.
- After a failed start, the next start of the runner service runs the
  previous release.
- The runner never installs a failed release again.

## Idle swap

- Over a reconnectable connection, the runner installs a newer staged
  release after 2 minutes of idle time. The delay gives the next message
  time to arrive after a turn ends.
- With inherited stdio, the runner leaves a staged release for the next
  host start.
- The runner is idle when no turn runs in any thread, and no command waits
  or runs. A Claude turn that waits for background work is a running turn.
- The runner swaps only when its own release is confirmed.
- The swap ends the work as a shutdown does, and closes the connection.
  It then applies the release, and starts it in the same process. Each
  process that an agent started keeps running.
- After a failed swap that changed nothing, the runner sends a warning.
  It then connects again on its own release, and does not swap at idle
  again until its next start. Reason: the same failure then does not drop
  the connection every 2 minutes.

## The off switch

- `update.enabled = false` turns self-update off. Reason: a host that
  ships the runner, such as a desktop app or an image, owns its updates.
- With self-update off, the runner checks no feed, downloads nothing, and
  installs nothing. The `hello` offers no `update` capability.
- On Linux, `agent-runner update apply --startup` exits successfully with
  self-update off so the supervisor can start the active release. Other
  `agent-runner update` commands refuse to run while self-update is off.
- Self-update is also off on macOS, and in a build with an empty key
  list.

## Accepted risks

- A lost private key leaves runners on their release until a reinstall
  with a build that holds a new key.
- A leaked private key lets its holder sign releases, until a build
  without that key reaches each runner.
- A feed that serves an old manifest keeps runners on their release. A
  replayed manifest cannot install a lower version.
- A good release can count as failed. This happens when the backend stays
  away for longer than the confirm time at the first start of that
  release. The runner then waits for a later release.
- A broken release reaches each idle runner within minutes of its
  publication.
