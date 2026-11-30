# Repeated subagent runs split across threads

- **Severity:** Medium. **Likelihood:** Common. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Fix after merge.
- **Added:** 2026-11-28, from `calummoore/rust-agent-runner-normalization-93nr`.
- **Location:** `crates/runner-agents/src/codex/children.rs:89`, `crates/runner-agents/src/claude/children.rs:86`, `crates/runner-core/src/runtime/child.rs:38`, `docs/turns-and-agents.md:17`.
- **Reason:** Continuity changes the driver event interface and core child-turn storage across both providers.

- **Terms:**
  - **Child thread:** The read-only backend thread for one subagent of a running agent.
  - **Child run:** One turn of a child thread, with its own turn ID and end event.
- **Background:** `docs/turns-and-agents.md` gives each subagent its own thread and each run one turn in that thread. `thread.started` links that thread to its parent. `crates/runner-receiver/src/turns.rs` accepts subsequent turn starts for a known child and refuses repeat thread announcements in the same stream. The runner ends open child runs before it ends the parent turn.
- **Problem:** The Codex driver emits a fresh `ChildId` for each provider turn under a subagent thread. The Claude driver emits a new `ChildId` when the same task starts a different run. `Children::accept` in core allocates a thread and a turn for each new ID. The map starts empty for each parent turn, but `ResumeAgent` in `crates/runner-agents/src/codex/events.rs` can refer to a previously seen provider child thread.
- **Impact if no action:** Backends show one subagent as several threads. Consumers cannot associate its later output with its earlier runs.
- **Root question:** How can the runner keep repeated runs of one subagent on one read-only thread?
- **Options:**
  - **A.** Carry both a stable provider child identity and a run identity in the driver events. Reuse the thread for that child and allocate one turn per run. Retain safe child identities for the parent conversation so a later parent turn can reuse a child thread on a provider resume. Keep the current parent turn for descendant shutdown. `crates/runner-core/src/state/outbox.rs` reannounces open child runs on stream rotation. When rotation falls between runs, announce the reused thread before its first turn in the new stream. Extend `crates/runner-agents/tests/fixtures/codex.py` and `crates/runner-core/tests/scenarios/output.rs` to verify one thread announcement per stream, two distinct turn IDs, and exactly one end per turn. Include a child resumed by a later parent turn. Effort: Medium.
- **Left out:** The documented thread contract requires reuse. A distinct thread for every run would change that contract. A provider must supply stable identity before the runner can group its runs.
- **Wider fix:** A. Both drivers would use the same child-identity and run-identity boundary.
- **Previous examples:** `stopped_parent_ends_nested_children_from_the_inside_out` already checks the ordering for nested child runs in `crates/runner-core/tests/scenarios/output.rs`.
- **Related:**
  - [`preserve-oversized-event-warnings.md`](preserve-oversized-event-warnings.md) covers size errors in the same child announcement code.
  - The checkpoint rule applies when a child turn ends without a successful read. [Changed files of a turn](../../docs/files-and-stats.md#changed-files-of-a-turn)
  - [`ended-turn-records-grow-for-ever.md`](ended-turn-records-grow-for-ever.md) covers retention of child thread and turn records.
  - [`register-codex-org-skill-roots.md`](register-codex-org-skill-roots.md) extends the same Codex process fixture for thread setup.
  - `plans/follow-ups/codex-fixture-discovery-flakes.md`: same file. Its option A runs `codex.py` in place, with no copy, so a change of the fixture here must not depend on its own file name or folder.
  - `plans/follow-ups/codex-child-buffer-keeps-each-notification.md`: same code. The child identity of this item decides when a waiting notification in `Pending` can route.
- **Recommendation:** A. The core can keep its parent ordering and exactly-once end checks while it distinguishes a subagent from its runs.
- **Action:** Fix after merge, apply A, because it requires coordinated changes to driver events, core state, and backend-facing lifecycle tests.
