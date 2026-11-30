# Unknown Stops can fill the queue

- **Severity:** High. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** Yes.
- **Kind:** Needs decision.
- **Added:** 2026-11-30, from finding 3 on branch `calummoore/answers-commands-and-wire-rules-jagm`.
- **Location:** `crates/runner-protocol/src/commands.rs:74`, `Command::uses_command_budget`. `crates/runner-core/src/runtime/priority.rs:29`, `Shared::receive_command`. `crates/runner-core/src/link/session.rs:175`, `Link::read`. `crates/runner-core/src/secrets/service.rs:28`, `Shared::answer_tool`. `crates/runner-receiver/src/command.rs:100`, budget reservation. `crates/runner-receiver/src/store.rs:119`, `RunnerState::prepare_command`. `docs/protocol.md:262`, “Command budget”. `docs/turns-and-agents.md:64`, “Turns”.
- **Reason:** Charging Stops for unknown turns would change the protocol's zero-budget allowance and its Stop ordering rule.

- **Terms:**
  - **Command budget:** The runner's 32 slots for ordinary queued commands across connections.
  - **Command inbox:** The queue between the connection reader and the command engine.
  - **Pending turn:** A turn whose `turn` command the runner accepted and whose worker has yet to register a Stop signal.
- **Background:** On 30 November 2026 the user chose a command budget with room for Stop. The protocol lets the backend send `stop` at zero budget and says it waits for no earlier command. The runner signals a turn directly once its worker registers a Stop signal. A Stop for an unknown turn needs a durable stopped end. Tool and secret replies also bypass the budget because the runner handles them directly against its own open requests.
- **Problem:** `Shared::receive_command` deduplicates by command ID. Stops for pending or unknown turns with distinct command IDs enter the inbox, including multiple Stops for one target. A stalled save lets those commands accumulate without limit.
- **Impact if no action:** The backlog can exhaust memory and stop the runner, which interrupts active turns.
- **Root question:** How should the runner admit Stops that need a new turn record while keeping cancellation responsive?
- **Options:**
  - **A.** Keep every Stop exempt and accept the queue exposure. Effort: Small.
  - **B.** Preserve direct cancellation for turns with workers and extend it to pending turns. Keep those Stops out of the inbox, including repeat Stops. Charge Stops that create a record to the ordinary budget. Both peers need a rule for distinguishing those Stops across reconnects. The receiver currently records a Stop and a sent turn with the same `Sent` status. The runner remembers Stop targets so it can cancel a pending turn when its worker starts. Effort: Medium.
  - **C.** Give Stops that queue new work a separate allowance. Both peers track it independently. Effort: Large.
- **Left out:** Dropping unknown Stops breaks the stopped-end requirement. Charging active Stops can prevent cancellation when the budget is empty.
- **Wider fix:** B. Admission follows whether the Stop needs to queue new work.
- **Previous examples:** Commit `83206bc` made the inbox unbounded to let the reader keep signalling active Stops when a save stalls the engine.
- **Related:**
  - `plans/follow-ups/stop-drops-detached-turn-saves.md` uses the same blocked-save setup to check how Stop affects durable writes.
  - [Turns](../../docs/turns-and-agents.md#turns) defines when the receiver refuses repeats and when the runner retires the records that unknown Stops create.
  - `plans/follow-ups/held-app-notes-can-fill-the-command-budget.md`: same cause and shared wider fix. Held app notes are another command class that the one shared budget cannot hold without blocking other commands. Option C here and option B there can share one allowance for each command class.
  - `plans/follow-ups/reconnects-resend-closed-repairs.md`: same code. Both items change the receiver store around `RunnerState::prepare_command`. Option B there adds a repair admission operation to the same `RunnerStore`.
- **Recommendation:** B. It bounds new work and preserves cancellation for turns the runner already admitted.
- **Action:** Ask the user, because B limits which Stops the backend can send at zero budget and changes the ordering rule for unknown Stops.
