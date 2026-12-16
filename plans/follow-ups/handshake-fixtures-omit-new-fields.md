# Handshake fixtures can omit new fields

- **Severity:** Medium. **Effort:** Small. **Confidence:** High. **Harder later:** Yes.
- **Kind:** Needs decision.
- **Added:** 2026-12-01, from branch `calummoore/rust-agent-runner-normalization-93nr`, review finding 1039 option D.
- **Location:** `crates/runner-protocol/src/handshake.rs:91`, `crates/runner-protocol/src/handshake.rs:124`, `crates/runner-protocol/src/_tests_/handshake_snapshots.rs:55`, `crates/runner-protocol/src/_tests_/mod.rs:48`.
- **Reason:** Requiring every future handshake field in fixtures introduces a compile-time coverage rule for both handshake types.

- **Terms:**
  - **Handshake:** The runner's `hello` offer followed by the backend's `welcome` reply.
- **Background:** `assert_wire_snapshot` decodes a literal JSON fixture, encodes the typed result, and compares it to the fixture. The current fixtures cover `stopCancel`, `commandBudget`, and `noticeBudget` when present and when omitted.
- **Problem:** An optional Rust field can be added without forcing an update to the literal fixtures. Before commit `54b6cf1`, neither handshake fixture exercised any of those three keys.
- **Impact if no action:** Future fields can ship without coverage for their published spellings or encoding.
- **Root question:** How should a new handshake field require an explicit decision about its wire coverage?
- **Options:**
  - **A.** Keep the current literal fixtures and add an explicit case during each handshake change. This keeps fixture construction simple and relies on review for new optional fields. Effort: Small.
  - **D.** Construct `Hello` and `Welcome` fixture struct literals that name every field without a struct update. Give each optional field a value in the full fixture and keep an omission case. Compare the encoded values with independent literal wire fixtures and verify decoding back to the typed values. The compiler flags each added field at the fixtures. Effort: Small.
- **Left out:** A generated JSON fixture can inherit the same spelling change as the serializer and miss the wire regression.
- **Wider fix:** D. The compiler requires the author to name each added field, and the independent JSON fixture checks its wire spelling.
- **Previous examples:** Commits `740307a`, `5c75eaa`, and `fb0be38` introduced `commandBudget`, `noticeBudget`, and `stopCancel` without corresponding literal handshake fixtures.
- **Related:** `plans/follow-ups/agent-probe-hides-why-it-drops-a-program.md`: same code. Its option B adds a field to `hello`, and this item covers the fixtures of each new `hello` field.
- **Recommendation:** D. It keeps independent wire expectations while making field coverage explicit.
- **Action:** ask the user, because D establishes a test for the whole class of future handshake field omissions.
