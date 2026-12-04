# Gateway route rule lives in the sidecar

- **Severity:** Medium. **Effort:** Medium. **Confidence:** High. **Harder later:** Yes.
- **Kind:** Needs decision.
- **Added:** 2026-12-01, from branch `calummoore/rust-agent-runner-normalization-93nr`, review findings 940 option D and 1041 option C.
- **Location:** `crates/runner-sidecar/src/revocation/client.rs:30`, `crates/runner-cli/src/revoke_turn.rs:12`, `crates/runner-core/src/runtime/prepare.rs:60`, `crates/runner-protocol/src/credentials.rs:71`, [Gateway routes](../../docs/credential-sidecar.md#gateway-routes).
- **Reason:** Moving the route rule into the protocol requires deciding whether all core embedders must use the binary's model gateway paths.

- **Terms:**
  - **Model gateway URL:** The base address for an agent's model requests.
  - **Revoke route:** The gateway endpoint that disables a turn token.
- **Background:** The binary requires `gatewayUrl` to end with `/v1/model/claude` or `/v1/model/codex`, allowing trailing slashes. Since 2026-12-04, a host program that embeds the runner through the `runner-cli` library has the same requirement, because `Composition` in `crates/runner-cli/src/composition.rs` adds the same turn revoker, and [Gateway routes](../../docs/credential-sidecar.md#gateway-routes) says so. A host that composes `runner-core` directly still chooses its own revoker. The CLI adapter calls the sidecar builder to check the suffix and replace it with `/v1/turn/revoke`. The builder keeps the preceding path prefix. The core validates the HTTP target and calls `Revoker::revocation_url` when `Services::turn_revoker` is set. That optional service defaults to `None`.
- **Problem:** The sidecar owns the route rule, so core admission relies on the embedding application to connect it. The CLI and builder tests cover the shipped path. A core embedding can omit that validation or implement a different rule.
- **Impact if no action:** New embeddings or client code can accept a gateway path with no supported revoke route.
- **Root question:** Which callers should enforce the model gateway path rule before allowing a turn to start?
- **Options:**
  - **A.** Keep route validation in the configured revoker. The CLI and sidecar tests cover the binary. Embedders decide how to validate their gateway URLs. Effort: Small.
  - **E.** Put a shared checked route helper next to `parse_gateway_url` in `runner-protocol` and have the CLI and sidecar call it. Keep the rule optional for `runner-core` embeddings. Effort: Medium.
  - **D.** Move validation and derivation next to `parse_gateway_url` in `runner-protocol`. Require the same two model suffixes at core admission and in the sidecar client. Update the credential contract to cover embedders and test each consumer. Effort: Medium.
- **Left out:** Copying the suffix check into the core creates two implementations that can disagree.
- **Wider fix:** D. One protocol rule can serve admission and revocation for all callers.
- **Previous examples:** Commit `6d719f8` moved common gateway URL parsing into `runner-protocol` for admission, drivers, and sidecar clients. Commit `1c05862` covers refusal through the production builder and CLI.
- **Related:**
  - `plans/follow-ups/refused-turn-revocation-delays-other-threads.md` covers the timing of the revocation call after validating the route.
  - `plans/follow-ups/helper-names-can-drift-from-served-commands.md`: a similar cause. The binary applies a rule that the libraries leave to each embedder, and only the binary's tests cover it.
- **Recommendation:** D. It would give core embedders and the shipped sidecar the same route contract.
- **Action:** ask the user, because applying the binary's route rule in the core would change the credential contract for its embedders.
