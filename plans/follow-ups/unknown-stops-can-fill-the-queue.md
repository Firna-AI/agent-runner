# Unknown Stops can fill the queue

- **Severity:** High. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** Yes.
- **Kind:** Needs decision.
- **Added:** 2026-11-30, from finding 3 on branch `calummoore/answers-commands-and-wire-rules-jagm`.
- **Location:** `crates/runner-protocol/src/commands.rs:74`, `Command::uses_command_budget`. `crates/runner-core/src/runtime/priority.rs:29`, `Shared::receive_command`. `crates/runner-core/src/link/session.rs:174`, `Link::read`. `docs/protocol.md:242`, “Command budget”. `docs/turns-and-agents.md:63`, “Turns”.
- **Reason:** The current protocol allows `stop` at zero budget. Changing admission for unknown turns needs a user decision.

- **Terms:**
  - **Command budget:** The number of ordinary commands a backend can send before it needs another grant.
  - **Command inbox:** The queue between the connection reader and the command engine.
- **Background:** The protocol lets a backend send `stop` at zero budget and says it waits for no earlier command. The runner signals a turn directly once its worker has registered a Stop signal. A Stop for an unknown turn needs a durable stopped end and goes through the inbox. The 32-slot ordinary budget covers queued commands across reconnects.
- **Problem:** Every Stop bypasses the budget. `Shared::receive_command` signals an active turn directly, but lets Stops for unknown targets enter the inbox. While a save stalls the engine, Stops for distinct unknown turns can accumulate without limit.
- **Impact if no action:** A backlog can exhaust memory and interrupt active turns.
- **Root question:** How should the runner admit Stops that need a new turn record while keeping cancellation responsive?
- **Options:**
  - **A.** Keep every Stop exempt and accept the queue exposure. Effort: Small.
  - **B.** Preserve direct cancellation for turns with workers and extend it to admitted turns still waiting for a worker. Charge Stops that create a record to the ordinary budget. Both peers need a rule for distinguishing those Stops across reconnects. Effort: Medium.
  - **C.** Give Stops that queue new work a separate allowance. Both peers track it independently. Effort: Large.
- **Left out:** Dropping unknown Stops breaks the stopped-end requirement. Charging active Stops can prevent cancellation when the budget is empty.
- **Wider fix:** B. Admission follows whether the Stop needs to queue new work.
- **Previous examples:** Commit `83206bc` made the inbox unbounded to let the reader keep signalling active Stops when a save stalls the engine.
- **Related:** `plans/follow-ups/stop-drops-detached-turn-saves.md` uses the same blocked-save setup to check how Stop affects durable writes.
- **Recommendation:** B. It bounds new work and preserves cancellation for turns the runner already admitted.
- **Action:** Ask the user, because B limits when a backend may send Stop for an unknown turn.
