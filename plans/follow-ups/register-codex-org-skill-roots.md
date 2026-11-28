# Codex misses shared skill discovery roots

- **Severity:** Medium. **Likelihood:** Common. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Fix after merge.
- **Added:** 2026-11-28, from `calummoore/rust-agent-runner-normalization-93nr`.
- **Location:** `crates/runner-files/src/skills/mod.rs:54`, `crates/runner-files/src/skills/org/mod.rs:128`, `crates/runner-core/src/runtime/file_input.rs:139`, `crates/runner-agents/src/codex/threads.rs:29`.
- **Reason:** The file service and core need a new launch handoff after the provider features are in place.

- **Terms:**
  - **Org skill:** A skill folder from the public repository configured by `org_skills.repository` in an `org-skills` build.
  - **Discovery root:** An absolute directory the provider scans for skills when it opens a thread.
- **Background:** `crates/runner-files/src/skills/org/export.rs` creates private Claude and Codex copies of the skill folders. `crates/runner-files/src/skills/org/mod.rs` merges the copies after local entries, so the first root wins name collisions. The Codex copy removes executable front matter and escaping or dangling links, and makes inline shell syntax inert even with `org_skills.trusted` enabled. Codex turn capture currently requires `skills.enabled` and a negotiated `skills` capability. `docs/optional-reports.md` gives the sanitization and refresh contract.
- **Problem:** `TurnInventory::discovery_directory` supplies a directory only for Claude. Core passes it in `AgentStart::skill_directory` and retains the inventory through session close. The Codex launch handoff drops the directory. `Setup::connect` opens the thread without registering the sanitized Codex inventory, although Codex receives individual `SKILL.md` paths for selected mentions.
- **Impact if no action:** A Codex turn can miss org skills that appear in the runner's skills report. It cannot discover them on its own.
- **Root question:** How can Codex discover the same sanitized org skills that the runner reports?
- **Options:**
  - **A.** Give the file service a Codex discovery view of the unshadowed, sanitized entries. Carry its roots through the core's turn capture and the driver launch handoff in `crates/runner-agents/src/opening.rs`. Keep the snapshot alive until the process closes. After App Server initialization, send `skills/extraRoots/set` with absolute `extraRoots` and wait for its success before `thread/start`, `thread/resume`, or `thread/fork`. Codex 0.170.0 supports this request and resolves structured skill input against paths in the catalog it discovers. Use the same paths for automatic discovery and for explicit selection. Extend `crates/runner-agents/tests/fixtures/codex.py` and `crates/runner-files/tests/org_skills.rs` to check startup order, selection, local precedence, and snapshot lifetime. Effort: Medium.
  - **B.** Put the same sanitized inventory in native skill locations under the private Codex home before starting App Server. This also needs the handoff and a copy or link layout tied to the pinned Codex version. Effort: Medium.
- **Left out:** Explicit mentions alone leave Codex discovery incomplete. Using the raw repository would bypass sanitization.
- **Wider fix:** None. The missing registration is specific to Codex. Both provider copies already share sanitization.
- **Previous examples:** `crates/runner-agents/src/claude/launch.rs` registers the captured Claude directory with `--add-dir` before startup.
- **Related:**
  - [`repeated-port-and-skill-keys-pass-the-cut.md`](repeated-port-and-skill-keys-pass-the-cut.md) covers duplicate report entries and cites the current org-skill precedence rule.
  - [`reuse-subagent-child-thread.md`](reuse-subagent-child-thread.md) extends the same Codex process fixture for child notifications.
  - `plans/follow-ups/codex-fixture-discovery-flakes.md`: same file. Its option A runs `codex.py` in place, with no copy, so a change of the fixture here must not depend on its own file name or folder.
- **Recommendation:** A. App Server can register the captured view through its own protocol, and the original skill paths can stay stable for the turn.
- **Action:** Fix after merge, apply A, because the handoff crosses the file service, core, and the Codex driver.
