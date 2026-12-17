# Peers duplicate command budget negotiation

- **Severity:** Low. **Effort:** Medium. **Confidence:** High. **Harder later:** Yes.
- **Kind:** Fix after merge.
- **Added:** 2026-12-01, from branch `calummoore/rust-agent-runner-normalization-93nr`, review finding 1042 option C.
- **Location:** `crates/runner-protocol/src/commands.rs:78`, `crates/runner-core/src/link/negotiation.rs:109`, `crates/runner-core/src/link/command.rs:189`, `crates/runner-receiver/src/command.rs:62`, `crates/runner-receiver/src/command.rs:71`, `crates/runner-receiver/src/connection.rs:126`, `crates/runner-receiver/src/connection.rs:148`, [Command budget](../../docs/protocol.md#command-budget).
- **Reason:** The peers agree today, and extracting their negotiation rules touches both send paths and the runner's hard queue limit.

- **Terms:**
  - **Command class:** The protocol's ordinary or notice category for a queued command.
  - **Negotiated credit:** A slot that a peer spends against an allowance echoed in `welcome`.
- **Background:** Both peers use `Command::budget_class` to classify a command. They apply the handshake flags in separate places. The runner also keeps hard queue limits when the peer declines both allowances.
- **Problem:** `Negotiated::credit` and `Connection::reserve` separately map note commands to the ordinary allowance when the peer declines the note allowance. The runner and receiver also gate ordinary Stop credit separately on `stopCancel`.
- **Impact if no action:** A change in one peer can spend a slot that the other peer never renews. This can delay a command even when the correct allowance has room.
- **Root question:** How can both peers apply the same allowance rules in every supported handshake?
- **Options:**
  - **B.** Keep the completed cleanup that uses the common command class directly. Add public-boundary tests for both peers under each legacy and current combination. The tests can catch drift after it is introduced. Effort: Medium.
  - **C.** Put one negotiation-aware classifier in `runner-protocol` and use it in both peers. Return enough information to preserve the runner's hard queue class and the negotiated credit that each command spends. Cover negotiated and legacy Stop, notices using ordinary credit, and priority frames. Effort: Medium.
- **Left out:** Boolean budget predicates duplicate the command class and omit negotiation state, so they cannot express the legacy rules.
- **Wider fix:** C. A shared classifier gives both peers the same queue and credit decision.
- **Previous examples:** Commit `95f452b` replaced the receiver's copy of the event tag table with the protocol's event kind. Commit `f6e47f1` verifies that both peers charge a fallback Stop to ordinary credit when both allowances are active.
- **Related:** `plans/follow-ups/stop-cancel-waits-for-store.md` can change who attempts priority cancellation. Priority cancellation uses no negotiated credit under either send order.
  - `plans/follow-ups/long-docs-pass-the-length-target.md`: same file. Its option A moves `## Commands` of `docs/protocol.md`, with "Command budget", which this item links. So that branch updates the link here.
- **Recommendation:** C. Keep one shared rule for charging grants while preserving the runner's independent hard bounds.
- **Action:** fix after merge, apply C, because the current wire tests cover the shared behavior and the refactor spans both peers.
