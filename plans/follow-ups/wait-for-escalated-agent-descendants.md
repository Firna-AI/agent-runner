# Agent shutdown can outrun descendant exit

- **Severity:** Medium. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Fix after merge.
- **Added:** 2026-11-28, from `calummoore/rust-agent-runner-normalization-93nr`.
- **Location:** `crates/runner-agents/src/process.rs:63`, `crates/runner-agents/src/session.rs:126`, `crates/runner-agents/src/session.rs:182`, `crates/runner-core/src/runtime/turn.rs:142`, `docs/turns-and-agents.md:77`.
- **Reason:** Waiting for descendants after escalation needs a shutdown check that accounts for process exit and reaping on Linux and macOS.

- **Terms:**
  - **Process group:** The Unix group containing the launched agent and the descendants that stay in that group.
  - **Escalation:** The `SIGKILL` that the driver sends after the five-second `SIGTERM` wait expires.
- **Background:** Both drivers launch the provider in a new process group. The session task runs `Process::close`, and the core awaits it before saving the turn end. `Process` owns the provider's private files. `docs/turns-and-agents.md` requires agent process exit before the runner sends the turn end. The current `AgentClose` returns receipts and replies and has no cleanup status.
- **Problem:** The graceful branch waits for the main child and checks the group with `test_kill_process_group`. The escalation branch sends `SIGKILL`, awaits only the main child, and clears the group. Sending a signal does not establish that every group member has stopped executing.
- **Impact if no action:** The driver can remove process files and report close while a group descendant is still exiting. That descendant can overlap turn teardown.
- **Root question:** How can session close track descendants after it escalates the process group?
- **Options:**
  - **A.** After `SIGKILL`, wait for the main child and check for live members of the process group. Surface a cleanup deadline through the session boundary while the driver continues to own cleanup. Keep the turn end pending until the group has no live members. Account for reparented zombies so they cannot hold the close forever. Add a fixture whose group member ignores `SIGTERM` and check that the escalation path observes its exit before it reports close. Effort: Medium.
  - **B.** Run the provider in an OS-managed scope with a lifetime the runner can await. This also addresses detached descendants where the host can enforce containment. It needs platform-specific support. Effort: Large.
- **Left out:** An unbounded group poll can hang on a zombie that another process must reap. A list of children captured once can miss a descendant created during shutdown.
- **Wider fix:** B. An enforceable scope can cover descendants that leave the original group.
- **Previous examples:** `crates/runner-agents/src/process.rs:71` checks group liveness during the existing graceful wait.
- **Related:**
  - [Approved secret commands](../../docs/secrets.md#the-run) use a process scope for each run. This item covers waiting for descendants that stay in the agent's process group.
  - `plans/follow-ups/macos-secret-runs-leave-descendants.md`: same class. That item covers approved-run descendants that leave a macOS process group. Its options C and D give a host scope that option B here could reuse.
  - [`stop-drops-detached-turn-saves.md`](stop-drops-detached-turn-saves.md) changes supervision around the same session close and turn end.
  - `plans/follow-ups/core-restores-only-driver-listed-inputs.md`: same code. Its options change the close contract, `AgentClose` and `Session::close`, that option A here extends with a cleanup deadline.
- **Recommendation:** A. It closes the gap in the existing Unix shutdown path on both supported platforms.
- **Action:** Fix after merge, apply A, because the driver can extend its existing escalation without adding a host containment requirement.
