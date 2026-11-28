# Contain every approved command descendant

- **Severity:** High. **Effort:** Large. **Confidence:** High. **Harder later:** No.
- **Kind:** Needs decision.
- **Added:** 2026-11-28, from `calummoore/secrets-approved-runs-and-backend-tools-f56z`, finding 2.
- **Location:** `crates/runner-core/src/secrets/process.rs:63`, `crates/runner-core/src/secrets/process.rs:108`, `docs/secrets.md:93`.
- **Reason:** Full cleanup needs a containment design for Linux and macOS and a decision about host requirements.

- **Terms:**
  - **Process group:** A Unix group of processes that the runner can signal together.
  - **Process scope:** An operating-system resource that controls the lifetime of its member processes.
  - **First root:** The first folder in the runner's settings, which is the repository.
- **Background:** The runner executes approved commands in a fresh process group with the granted values in the environment. Its contract requires cleanup of the command and every process that it started when the turn ends. Secrets are supported on Linux and macOS.
- **Problem:** Cleanup in `process.rs` signals the original group when the shell exits or the turn ends. A descendant can leave that group and retain the approved environment. A runner crash also skips voluntary cleanup unless the host terminates the run's processes.
- **Impact if no action:** A surviving descendant can retain approved values after the turn ends. An open output pipe from a detached descendant can also delay the tool result.
- **Root question:** How does the runner end access to the approved environment on run exit, turn end, or runner failure?
- **Options:**
  - **A.** Document a process-group cleanup guarantee. Detached processes can survive. Effort: Small.
  - **B.** Enforce an operating-system process scope for each run. Validate supported containment on Linux and macOS, including runner failure. Effort: Large.
  - **C.** Run approved commands in isolated environments that have their own lifetime and can reach the first root. This changes how commands run on the host. Effort: Large.
- **Left out:** A process-tree snapshot can miss reparented processes. Linux-only supervision needs a separate lifetime policy on macOS. Environment markers lose coverage when a process changes its environment.
- **Wider fix:** C. The isolated environment becomes the unit of secret delivery and cleanup.
- **Previous examples:** None found.
- **Related:** [`wait-for-escalated-agent-descendants.md`](wait-for-escalated-agent-descendants.md) covers waiting for agent descendants that stay in the group after escalation.
- **Recommendation:** B. It can preserve the current run and lifetime contract once containment support is established for both operating systems.
- **Action:** Ask the user, because narrowing the lifetime guarantee changes `docs/secrets.md` and keeping it needs a decision about platform support and host setup.
