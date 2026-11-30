# MemoryStore tests bypass receiver state reloads

- **Severity:** Medium. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Needs decision.
- **Added:** 2026-11-30, from branch `calummoore/rust-agent-runner-normalization-93nr`, option B of review finding 839.
- **Location:** `crates/runner-receiver/src/memory.rs:22` holds state. Its `RunnerStore` implementation starts at `:56`. `crates/runner-receiver/src/store.rs:92` defines the serializable state. `crates/runner-receiver/src/_tests_/state_tests.rs:21` covers read receipts after reload.
- **Reason:** Storing JSON in the shared test store would add reload coverage for a class of defects across its callers and needs a decision.

- **Terms:**
  - **`RunnerState`:** The receiver's serializable record of one runner's turns, stream positions, and read receipts.
  - **`MemoryStore`:** The receiver's public in-memory implementation of `RunnerStore`, used by examples and integration tests.
- **Background:** A receiver backend can save `RunnerState` with its event receipts and reload it after a restart. `MemoryStore` retains the same state object across operations and reconnects. The backend example and the core integration test harness both use it. A focused unit test now reloads a read receipt and checks command preparation on a fresh stream.

  See `crates/runner-receiver/examples/memory_backend.rs:64` and `crates/runner-core/tests/support/mod.rs:177`.
- **Problem:** Tests that use `MemoryStore` bypass serialization. Temporarily skipping `read_notices` in serde left the existing sender tests passing before the focused reload test was added.
- **Impact if no action:** Changes to the stored shape of other state can pass tests that keep the state object alive. Those changes can lose state when a backend reloads it.
- **Root question:** How can receiver tests catch regressions that occur when the backend saves and reloads its state?
- **Options:**
  - **A.** Keep the focused reload tests and add a case for each stored behavior. This keeps the store simple and tests only the cases that have a reload test. Effort: Small.
  - **B.** Store each `RunnerState` as JSON inside `MemoryStore`. Deserialize it before each state operation and serialize the updated state before committing it with any event receipt. Keep the operation under the same transaction lock. Each test that uses `MemoryStore` then exercises reloads. This adds JSON work for the entire state, including report parts and partial tool details, to each state operation in tests and examples. Effort: Medium.
  - **C.** Add a persistent store for the receiver integration tests and run the state scenarios against it. This exercises persistence across process lifetimes and adds a storage fixture. Effort: Large.
- **Left out:** Reconnecting with the current `MemoryStore` reuses the same state object and bypasses serde.
- **Wider fix:** B. The shared store makes tests exercise the serialization boundary for every state field they use.
- **Previous examples:** None found.
- **Related:** `plans/follow-ups/read-notes-can-block-a-valid-turn.md` changes how the receiver uses the read receipts kept in this state.
- **Recommendation:** B. It gives existing `MemoryStore` tests coverage at the storage boundary.
- **Action:** Ask the user, because B adds a class test that changes how the receiver and core integration tests exercise stored state.
