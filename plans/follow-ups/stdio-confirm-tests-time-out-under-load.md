# Stdio confirm tests time out under load

- **Severity:** Medium. **Effort:** Small. **Confidence:** Medium. **Harder later:** No.
- **Kind:** Fix after merge.
- **Added:** 2026-11-28, from `calummoore/rust-agent-runner-normalization-93nr`, seen in the stats, updates, and files workspaces of that plan.
- **Location:** `crates/runner-cli/tests/stdio_confirm.rs:39`, `crates/runner-cli/tests/stdio_confirm.rs:49`
- **Reason:** The tests pass on rerun and in every gate on the merged tree, and the fix must find the slow step before it changes the test.

- **Terms:**
  - **Stdio confirm test:** an integration test that starts `agent-runner run` over inherited pipes, reads a numbered event, and confirms it.
- **Background:** The two tests in `crates/runner-cli/tests/stdio_confirm.rs` wrap the exchange in `tokio::time::timeout(Duration::from_secs(5), ...)`. The runner saves each event to its state file with `fsync` before it sends it. Three parallel workspaces ran the gate on slow disks or during concurrent builds.
- **Problem:** Both tests failed with `Err(Elapsed(()))` in three separate workspaces. Each failure passed on an isolated rerun. One workspace traced the delay to file-sync latency. Its run passed with the test temp folder on tmpfs.
- **Impact if no action:** The gate fails now and then for no product reason, and a real stdio regression can hide behind a rerun.
- **Root question:** How does the stdio confirm test prove the flush order without depending on disk speed?
- **Options:**
  - **A.** Wait on an explicit readiness signal from the runner, such as its first event line, with no wall-clock limit. Keep a generous outer limit only to end a hung test. Effort: Small.
  - **B.** Run the test with a state folder on a memory file system, or a disk fake, so that `fsync` costs nothing. Effort: Small.
  - **C.** Raise the timeout. This hides the cause and is blocked as a raised time limit. Effort: Small.
- **Left out:** C, because the rules block a raised time limit.
- **Wider fix:** A. A test that waits on a signal does not flake under load.
- **Previous examples:** None found.
- **Recommendation:** A. It keeps the real disk path and removes the timing dependency.
- **Action:** fix after merge, apply A, because the tests pass on every rerun, and the fix must first reproduce the flake and record pass counts.
