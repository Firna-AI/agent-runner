# Agent shutdown can outrun descendant exit

- **Severity:** Medium. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Fix after merge.
- **Added:** 2026-11-28, from `calummoore/rust-agent-runner-normalization-93nr`.
- **Location:** `crates/runner-agents/src/process.rs:64`, `Process::close`, with escalation at `:76`. `crates/runner-agents/src/session.rs:148`, where the session task closes the process, and `:212` to `:218`, where `Session::close` awaits the task. `crates/runner-core/src/runtime/turn.rs:126`, where the turn worker awaits session close, and `:154`, where it finishes the turn. `docs/turns-and-agents.md:85` to `:86`.
- **Reason:** Waiting for descendants after escalation needs a shutdown check that accounts for process exit and reaping on Linux and macOS.

- **Terms:**
  - **Process group:** The Unix group containing the launched agent and the descendants that stay in that group.
  - **Escalation:** The `SIGKILL` that the driver sends after the five-second `SIGTERM` wait expires.
- **Background:** Both drivers launch the provider in a new process group. The session task runs `Process::close`, and the core awaits it before saving the turn end. `Process` owns the provider's private files. `docs/turns-and-agents.md` requires agent process exit before the runner sends the turn end. The current `AgentClose` returns queued events and IDs of unconsumed commands and has no cleanup status.

  Approved secret commands use a process scope for each run. This item covers agent descendants that stay in their process group. [Approved secret commands](../../docs/secrets.md#the-run)
- **Problem:** The graceful branch waits for the main child and checks the group with `test_kill_process_group`. The escalation branch sends `SIGKILL`, awaits only the main child, and clears the group. Sending a signal does not establish that every group member has stopped executing.
- **Impact if no action:** The driver can remove process files and report close while a group descendant is still exiting. That descendant can overlap turn teardown.
- **Root question:** How can session close track descendants after it escalates the process group?
- **Options:**
  - **A.** After `SIGKILL`, wait for the main child and check for live members of the process group. Extend `AgentClose` and `Session::close` to surface a cleanup deadline while the driver owns cleanup. Keep the turn end pending until the group has no live members. This can extend turn teardown. Account for reparented zombies so they cannot hold the close forever. Add a fixture whose group member ignores `SIGTERM` and check that the escalation path observes its exit before it reports close. Effort: Medium.
  - **B.** Run the provider in an OS-managed scope with a lifetime the runner can await. This also addresses detached descendants where the host can enforce containment. It needs platform-specific support. Effort: Large.
- **Left out:** An unbounded group poll can hang on a zombie that another process must reap. A list of children captured once can miss a descendant created during shutdown.
- **Wider fix:** B. An enforceable scope can cover descendants that leave the original group.
- **Previous examples:** Commit `56b8a3e` added a host scope for approved Linux commands to contain descendants that can escape group cleanup.
- **Related:**
  - `plans/follow-ups/macos-secret-runs-leave-descendants.md`: same class. That item covers approved-run descendants that leave a macOS process group. Its options C and D give a host scope that option B here could reuse.
  - [`stop-drops-detached-turn-saves.md`](stop-drops-detached-turn-saves.md) changes supervision around the same session close and turn end.
  - `plans/follow-ups/core-restores-only-driver-listed-inputs.md`: same code. Its options change the close contract, `AgentClose` and `Session::close`, that option A here extends with a cleanup deadline.
  - `plans/follow-ups/stop-during-failure-skips-file-scan.md`: same code. Its Stop handling includes the session close at `crates/runner-core/src/runtime/turn.rs:126`, which option A can extend.
- **Recommendation:** A. It closes the gap in the existing Unix shutdown path on both supported platforms. B requires host containment support on both platforms.
- **Action:** Fix after merge, apply A, because the Medium-severity failure requires a descendant to remain active after escalation.
