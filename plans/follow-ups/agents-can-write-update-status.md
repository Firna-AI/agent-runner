# Agents can write the update status record

- **Severity:** High. **Effort:** Large. **Confidence:** High. **Harder later:** No.
- **Kind:** Needs decision.
- **Added:** 2026-11-29, from `calummoore/rust-agent-runner-normalization-93nr`, raised by the self-update workspace of that plan.
- **Location:** `crates/runner-update/src/install.rs:174`, `crates/runner-update/src/install.rs:183`, `docs/deployment.md:93`
- **Reason:** Option A is already in force as a deployment rule, and options B and C need a protocol or a new trust boundary.

- **Terms:**
  - **Install owner:** the user that owns the release folders and runs `agent-runner update apply`, separate from the runner user.
  - **Status folder:** `update.root/status`, where the runner writes `trial-confirmation.json` and `welcome.json` for the install owner to read.
- **Background:** The runner writes two records to the status folder. `trial-confirmation.json` holds the ID of a release trial that got a `welcome`. `welcome.json` holds the protocol versions that the backend accepted. The install owner reads them to decide whether to keep a trial release or roll it back, and which staged release is eligible. It always checks the manifest signature and each part digest, so it never installs unsigned code.
- **Problem:** Agents run as the runner's user. On a host with no further isolation, an agent process can write both records. `docs/deployment.md:93` now requires host isolation, such as a mount namespace that hides the folder from agents, and says to keep self-update off without it. Nothing in the code enforces that rule.
- **Impact if no action:** On a host that ignores the rule, an agent can make a signed but incompatible release eligible, or stop the rollback of a release that failed. It cannot install unsigned code.
- **Root question:** Which boundary proves that an update status record comes from the runner?
- **Options:**
  - **A.** Require host isolation, as `docs/deployment.md:93` states now. Agents must not see the status folder. Without that isolation, self-update stays off. This is in force. Effort: Small.
  - **B.** An authenticated handoff from the runner to the install owner. For example, the runner holds a key that agents cannot read and signs each record, and the install owner checks it. This needs the key to live outside the agent boundary, as the sidecar's logins do. Effort: Large.
  - **C.** The backend signs a receipt for each `welcome`, bound to the trial ID, with a key that the build trusts. The install owner checks the receipt. This adds a protocol field and a backend duty. Effort: Large.
- **Left out:** File permissions alone, because processes of the same user share the same rights.
- **Wider fix:** B. It keeps the protocol as it is and gives the install owner a record it can verify.
- **Previous examples:** The credential sidecar keeps logins outside the agent boundary for the same reason (`docs/credential-sidecar.md`).
- **Recommendation:** A for the first release. It fits the current updater and states the isolation it needs. B is the path if a host must run self-update next to untrusted agents of the same user.
- **Action:** ask the user, because protecting update status against hostile agents of the same user needs a deployment or protocol decision.
