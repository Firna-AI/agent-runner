# A bare spawn can escape the gateway drain

- **Severity:** Medium. **Effort:** Small. **Confidence:** Medium. **Harder later:** No.
- **Kind:** Needs decision.
- **Added:** 2026-12-01, from branch `calummoore/agents-panel-agent-runner-sidecar-stores-ut3e`, option E of review finding 3 of round 1, the blocked wider fix.
- **Location:** `crates/runner-sidecar/src/gateway.rs`, `Gateway::finish`. `clippy.toml` at the repository root, which holds the TLS `disallowed-methods` entries.
- **Reason:** The fix adds a new lint, and a new lint needs the user's approval.

- **Terms:**
  - **Gateway:** the HTTP routes in `runner-sidecar` that swap a turn token for a real login. The sidecar binary serves them, and a backend can embed them with `Gateway::router()`.
  - **Drain:** `Gateway::finish()`, which waits for the detached work of the gateway, such as OAuth rotations and turn revocations, before the process stops.
- **Background:**
  - A gateway runs some work in detached tasks, so that a caller that disconnects does not stop it. Examples are an OAuth rotation and the save of a turn revocation.
  - The fix of review finding 3 runs this work on one task tracker of the gateway. `Gateway::finish()` closes and drains that tracker. So an orderly stop does not lose a started revocation or a rotated refresh token.
  - Before that fix, the revocation save ran on a bare `tokio::spawn`, and `finish` did not wait for it.
- **Problem:** Nothing stops a later change from adding a new bare `tokio::spawn` in the sidecar. Such a task escapes the drain, as the revocation save did.
- **Impact if no action:** A later change can again lose started work at an orderly stop. For a revocation, the turn token then stays usable on other gateways until it expires.
- **Root question:** How does the sidecar keep every detached task under the drain of the gateway?
- **Options:**
  - **A.** Add `tokio::spawn` and `tokio::task::spawn` to `disallowed-methods` for the sidecar crate. Clippy reads only the nearest `clippy.toml`, so a crate file must copy the eight TLS entries of the workspace file. Give the few allowed uses, such as test helpers, an `#[expect]` with a reason. Effort: Small.
  - **B.** Add the two entries to the workspace `clippy.toml` for every crate, with `#[expect]` markers on the uses that other crates need. Effort: Medium.
  - **C.** Change nothing, and rely on review. Effort: Small.
- **Left out:** A test for each detached task. It is a test for the class and needs the user too, and a lint finds a new spawn before any test exists for it.
- **Wider fix:** A.
- **Previous examples:** Review finding 3 of round 1 on this branch. Commit `4bb50e3` protected queued file revocations from a disconnect with a detached task.
- **Recommendation:** A. It keeps the rule next to the one crate whose drain needs it, at a small cost.
- **Action:** ask the user, because the option adds a new lint, and the user decides each new lint.
