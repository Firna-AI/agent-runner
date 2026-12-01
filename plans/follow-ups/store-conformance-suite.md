# No check ties a store to its guarantees

- **Severity:** Medium. **Effort:** Large. **Confidence:** Medium. **Harder later:** No.
- **Kind:** Needs decision.
- **Added:** 2026-12-01, from branch `calummoore/agents-panel-agent-runner-sidecar-stores-ut3e`, option D of review finding 13 of round 2, the blocked wider fix. The direct fix, option E, keeps the hand-written test stores.
- **Location:** `crates/runner-sidecar/tests/support/stores/`, the in-memory `MemoryLogins` and `MemoryRevocations`. `docs/sidecar-stores.md`, section "Guarantees of a store". `crates/runner-sidecar/src/logins.rs` and `crates/runner-sidecar/src/revocation/mod.rs`, the store traits.
- **Reason:** The option is a test for the class and a new public test API, and both need the user's approval.

- **Terms:**
  - **Login store and revocation store:** the `LoginStore` and `RevocationStore` traits of `runner-sidecar`. A backend implements them over its own database to embed the gateway.
  - **Store guarantees:** the list in `docs/sidecar-stores.md` that each store must keep, such as one rotation right per login across gateways and a save that compares and writes in one step.
- **Background:**
  - The gateway tests under `crates/runner-sidecar/tests/` run two gateways over loopback HTTP with hand-written in-memory stores.
  - The stores hold a call or share one right between two gateways. Six of the eleven embedded tests need that. Generated `unimock` mocks exist only under `cfg(test)` and answer each call at once, so they cannot replace the stores.
  - The real file stores are crate-private, read their files once at start, and lock each file for one process, so they cannot serve two gateways.
- **Problem:** The guarantees exist only as prose and as one test fake. No check runs a real backend store against them. A backend store that works with one client and fails across independent database clients passes every test here.
- **Impact if no action:** A backend can ship a store that breaks a guarantee, for example a rotation right that two replicas both take. The login can then lose its refresh token.
- **Root question:** How do we know that each real store keeps the documented guarantees?
- **Options:**
  - **A.** Keep the hand-written stores, and change nothing. Effort: Small.
  - **B.** Add a store conformance suite to the library behind a Cargo feature. It checks each guarantee through two store handles from a factory that the caller gives: one right per login across handles, one right per `LoginId`, release after a dropped wait, compare-and-write, reads while a right is held, and a revocation that the second handle sees. Use order flags and hang guards, not elapsed time. Run it here against the file stores. The crate README tells backends to run it against their database store with independent connections. Effort: Large.
  - **C.** Do B, and move the in-memory stores into the library as reference stores under the same feature. This makes the public API larger. Effort: Large.
- **Left out:** Moving every embedded case into unit tests with generated mocks. Unit tests may not call the loopback upstreams, and the held-call cases would lose their assertions.
- **Wider fix:** B. Every store then passes one executable list of the guarantees.
- **Previous examples:** Review finding 5 of round 1 on the same branch, which repaired the in-memory fixture.
- **Recommendation:** B. It is the only option that checks a real backend store against the guarantees.
- **Action:** ask the user, because the option adds a test for the class and a public test API, and the user decides both.
