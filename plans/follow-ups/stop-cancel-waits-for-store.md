# Priority Stop waits for a store read

- **Severity:** High. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Needs decision.
- **Added:** 2026-12-01, from branch `calummoore/rust-agent-runner-normalization-93nr`, review finding 1037 option D.
- **Location:** `crates/runner-receiver/src/command.rs:183`, `crates/runner-receiver/src/connection.rs:37`, `crates/runner-receiver/src/receiver.rs:194`, [Stop admission](../../docs/protocol.md#stop-admission).
- **Reason:** Moving the send ahead of storage changes which requests can reach the runner and when callers receive local refusal errors.

- **Terms:**
  - **Priority Stop:** A `stop.cancel` frame that asks the runner to signal a pending or running turn without creating a record.
  - **End lock:** The per-thread lock that orders command sends and stored turn ends.
- **Background:** Stop admission allows `stop.cancel` for a turn whose end the backend has yet to store. The receiver checks registration and the end under the end lock, which the reader also takes when it stores a terminal event. A `known: false` reply leaves the command ID available for an ordinary `stop`. The receiver checks for a stored end before it sends that fallback.
- **Problem:** A stalled store read for the target still delays sending its priority Stop. Commit `95d64ac` prevents unrelated blocked reads from using cancellation slots. The send for this target still waits for its own read at `command.rs:199`.
- **Impact if no action:** A running agent can continue executing while the backend waits for the store to check that turn.
- **Root question:** Should a user be able to signal a turn when the backend cannot check whether it already ended?
- **Options:**
  - **B.** Keep the stored eligibility check before sending, then take a cancellation slot. This preserves the current local error order. The target's read can still delay its signal. Effort: Small.
  - **D.** Send `stop.cancel` before any store read when the peer accepts it. Use the result to decide whether to check storage and send the ordinary fallback. Specify how early signalling interacts with stored ends, read-only threads, and their confirmations before changing the send order. Effort: Medium.
- **Left out:** Keeping an in-memory copy of turn eligibility across reconnects needs an invalidation protocol across receiver instances. A stale copy would still change the local refusal behavior.
- **Wider fix:** D. Priority cancellation can then reach the runner independently of backend storage latency.
- **Previous examples:** Commit `95d64ac` moved slot acquisition after the lookup. Commit `b9ff9cc` separated note confirmations from turn ends so a stalled note could not delay a Stop.
- **Related:**
  - `plans/follow-ups/peers-duplicate-command-budget-negotiation.md` shares the Stop routing path. The classifier needs to keep priority cancellation free of command credit.
  - `plans/follow-ups/received-turns-lost-at-shutdown.md` also proposes a Stop admission change. Its option E would finalize pending turns as soon as they receive a priority Stop.
  - `plans/follow-ups/long-docs-pass-the-length-target.md`: same file. Its option A moves `### Stop admission` of `docs/protocol.md` to a new page, and option D here changes that rule, so the later of the two branches updates the other.
- **Recommendation:** D. It removes the target's own store read from the priority signal path.
- **Action:** ask the user, because D can send `stop.cancel` before the receiver verifies the rule that the backend has yet to store the turn's end.
