# Read notes can block a valid turn

- **Severity:** Medium. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Fix after merge.
- **Added:** 2026-11-30, from branch `calummoore/rust-agent-runner-normalization-93nr`, option B of review finding 838.
- **Location:** `crates/runner-receiver/src/command.rs:92` validates the original command, `:100` reserves budget, `:102` to `:111` take the note and end locks, `:117` calls the store, and `:134` removes read notes. `crates/runner-receiver/src/store.rs:35` defines the preparation contract and `:131` checks whether to register the turn. `crates/runner-protocol/src/codec.rs:135` checks the encoded command size against the limit in `crates/runner-protocol/src/limits.rs:14`.
- **Reason:** The failure needs a command near the size limit, and the fix changes the order in which the receiver looks up receipts and registers a turn.

- **Terms:**
  - **App note:** Backend context that can accompany the first message of a turn.
  - **Read receipt:** A committed `notice.read` event that identifies a note the agent took in.
  - **Turn registration:** The store operation that records a turn identity so the receiver can recognize its events.
- **Background:** The receiver validates a turn before registering it. It also removes app notes with stored read receipts before sending the command. The protocol limits a serialized command to 1,048,576 bytes.

  The 30 November 2026 design reserves command budget before taking the separate note and end locks. A refused send returns its slot.
- **Problem:** The receiver checks the original size before removing read notes. A probe returned `Error::CommandEncoding` for a 1,048,609-byte turn whose prepared command was 1,048,568 bytes.
- **Impact if no action:** The receiver rejects the user message along with the notes, even though the command it would send fits.
- **Root question:** How can a turn reach the runner when it fits after the receiver removes notes the agent already read?
- **Options:**
  - **A.** On a size error for a turn with notes, look up read receipts without registering the turn. Remove those notes and validate again before registration. This adds a separate path for oversized commands. Effort: Small.
  - **B.** Use one ordered path for turns with notes. Call `RunnerStore::prepare_command` with `register_turn: None` to look up read receipts, then filter and validate the outgoing command before registering the turn. Keep the command order and confirmation locks through preparation and sending. This adds a store call for each turn with notes. An oversized turn carrying notes can wait for a budget grant before the size check refuses it. Cover both a turn that fits after filtering and one that remains oversized. Check that refusal returns the slot and leaves the turn unregistered. Effort: Medium.
  - **C.** Give the store a fallible preparation callback that filters and validates the command before the transaction registers the turn. This changes the public store interface. Effort: Large.
- **Left out:** Registration before validation can record a turn the receiver will never send.
- **Wider fix:** B. Every turn with notes goes through the same validation of the command the receiver will send.
- **Previous examples:** Commit `c0f6460` moved command budget reservation before registration so a cancelled send could not leave an unsent turn registered.
- **Related:**
  - [Command budget](../../docs/protocol.md#command-budget) defines the budgets reserved in `send` for `turn` and `notice`.
  - `plans/follow-ups/reconnects-resend-closed-repairs.md` also uses the store check in `send`. Its repair check needs the latest stored state after budget reservation.
  - [Stop admission](../../docs/protocol.md#stop-admission) uses the same store to check the target before reserving an ordinary slot.
  - `plans/follow-ups/long-docs-pass-the-length-target.md`: same file. Its option A moves `## Commands` of `docs/protocol.md`, with "Command budget" and "Stop admission", which this item links. So that branch updates the links here.
- **Recommendation:** B. This applies the size limit to what the receiver sends while preserving validation before registration.
- **Action:** Fix after merge, apply B, because the confirmed failure requires a turn near the limit and the fix changes the receiver's ordered preparation path.
