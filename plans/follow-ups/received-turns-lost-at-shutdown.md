# Shutdown drops received turns without records

- **Severity:** High. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Outside the scope.
- **Added:** 2026-12-01, from branch `calummoore/rust-agent-runner-normalization-93nr`, during the check of review finding 937.
- **Location:** `crates/runner-core/src/runtime/engine.rs:72`, `crates/runner-core/src/runtime/priority.rs:221`, `crates/runner-core/src/runtime/prepare.rs:142`, [Turns](../../docs/turns-and-agents.md#turns).
- **Reason:** The drop predates the reviewed changes, and ending every received turn extends shutdown to commands that have yet to reach durable admission.

- **Terms:**
  - **Pending turn:** A received `turn` command for which the runner has yet to start an agent.
  - **Turn record:** The saved turn identity and its open or ended state.
  - **Priority Stop:** A `stop.cancel` frame that signals an existing turn and reports whether the runner handled it.
- **Background:** The turn protocol promises one end for each accepted turn and requires a record before agent startup. The backend registers the turn identity before sending `turn`, can resend it after reconnecting, and keeps the first end. The runner records the turn during admission, which may wait behind an attachment upload. During shutdown, the engine closes its inbox and aborts file work. It finishes pending turns signalled by a Stop and recovers saved open records.
- **Problem:** The shutdown path at `engine.rs:72` drops the other received turns without records from its inbox or file queue. The inbox test `shutdown_ends_an_acknowledged_stop_for_a_turn_in_the_engine_inbox` triggers shutdown with a failed save. It receives the stopped end for the signalled turn, then EOF while `other/unacknowledged` still has no end.
- **Impact if no action:** A backend that already registered a turn can wait across runner restart for an end that the runner never saved.
- **Root question:** What end should a received turn get when the runner shuts down before it records the turn?
- **Options:**
  - **D.** At shutdown, also give every received turn that still has no record a stopped `turn.completed`. Use `PendingTurn::finish` and `Shared::finish_pending_stop`. Keep identity validation and deduplication for queued commands with the same turn identity. Sequential finalization can wait up to two seconds for revocation for each added turn. Effort: Medium.
  - **C.** Save the turn identity before it waits for attachments or reaches the engine inbox. Recovery then covers shutdown and process crashes. This adds a write on receipt and changes the admission contract. Effort: Large.
  - **E.** Finalize a pending turn as soon as its priority Stop arrives, even when earlier file work still waits. Change the Stop admission rule in `docs/protocol.md` that says “A `stop.cancel` never queues work or creates a turn record.” Pair it with D for turns that received no Stop. Effort: Large.
- **Left out:** Dispatching the whole inbox can make shutdown wait indefinitely on an attachment operation. Relying on backend resend leaves the end missing if the runner never reconnects.
- **Wider fix:** C. A durable record on receipt makes early turn handling recoverable after a process crash as well as shutdown.
- **Previous examples:** At `a28e31b`, the engine already discarded the inbox and aborted file work during shutdown. Commit `d76f044` preserved acknowledged pending Stops in both queues. The test `stdio_eof_keeps_output_open_until_the_running_turn_has_its_end` in `crates/runner-core/tests/scenarios/link.rs` covers an end for a running turn.
- **Related:**
  - `plans/follow-ups/refused-turn-revocation-delays-other-threads.md` covers revocation before a terminal event. Options D and E would make the same call while ending pending turns.
  - `plans/follow-ups/stop-cancel-waits-for-store.md` also proposes a change to the Stop admission contract. Its early-send option and E both affect when a pending turn can end.
  - `plans/follow-ups/long-docs-pass-the-length-target.md`: same file. Its option A moves `### Stop admission` of `docs/protocol.md` to a new page, and option E here changes that rule, so the later of the two branches updates the other.
  - `plans/follow-ups/follow-up-kinds-can-contradict-actions.md`: work on this file. Its option A sets the **Kind** here to Needs decision, because the **Action** here is `ask the user`, and it adds the source to the **Added** line here.
- **Recommendation:** D. It uses the existing turn tracker and finalization path for graceful exits. C would also cover crashes and needs a decision on when to commit admission.
- **Action:** ask the user, because D would give a stopped end to turns received before the shutdown requirement currently applies to them.
