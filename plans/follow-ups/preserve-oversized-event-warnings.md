# Oversized lifecycle events can stop the runner

- **Severity:** High. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Outside the scope.
- **Added:** 2026-11-28, from `calummoore/secrets-approved-runs-and-backend-tools-f56z`, finding 4.
- **Location:** `crates/runner-core/src/runtime/child.rs:188`, `crates/runner-core/src/runtime/child.rs:198`, `crates/runner-core/src/runtime/end.rs:216`.
- **Reason:** Subagent announcements and terminal fallbacks belong to the turn lifecycle code outside the MCP work.

- **Terms:**
  - **Outbox:** The numbered events that the runner saved to send to the backend.
  - **Subagent:** Agent work reported by a parent session that the runner tracks as a read-only child thread.
- **Background:** `docs/protocol.md` sets a 1 MiB envelope limit and requires the runner to replace an oversized event with a numbered `event_too_large` warning. Turn ends must also survive a report that exceeds this limit.
- **Problem:** A subagent start with a large description or model can fail inside `try_append`. This error reaches the engine without a warning. The turn end path can also save a smaller end without recording the warning.
- **Impact if no action:** An oversized subagent start can stop the engine and every active turn. An oversized turn end can omit details without explaining the change to the backend.
- **Root question:** How does the outbox retain the warning while keeping each turn lifecycle transition consistent?
- **Options:**
  - **A.** Record the size warning in each branch that handles a size error. Keep the existing turn end fallback and define the subagent admission outcome. Effort: Medium.
  - **B.** Return an explicit outcome for each append that can record a size warning. Restrict direct appends to the outbox. Move the lifecycle paths and reconcile direct appends in `runtime/steering.rs` and `state/snapshots.rs`. Effort: Medium.
- **Left out:** Truncating any lifecycle event generically can remove the fields that identify the turn. A separate warning transaction can lose the warning on a crash.
- **Wider fix:** B. The outbox owns the warning policy for every caller.
- **Previous examples:** Approved requests and backend tool calls use `append_or_warn` in `crates/runner-core/src/secrets/service.rs`. Snapshot publication can record a size warning in `crates/runner-core/src/state/snapshots.rs:63`.
- **Related:** [`reuse-subagent-child-thread.md`](reuse-subagent-child-thread.md) covers thread continuity in the same child announcement code.
- **Recommendation:** B. It keeps the numbering and warning policy with the outbox.
- **Action:** Fix after merge, apply B, because it needs changes in the shared parent and subagent lifecycle code.
