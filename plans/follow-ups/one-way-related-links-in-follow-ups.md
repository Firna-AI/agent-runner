# Some follow-up items link only one way

- **Severity:** Low. **Effort:** Small. **Confidence:** High. **Harder later:** No.
- **Kind:** Outside the scope.
- **Added:** 2026-12-16, from branch `calummoore/local-mode-runner-machine-login-turn-3lpf`, from the fresh check of its new follow-up items.
- **Location:** The **Related** slots of these items under `plans/follow-ups/`. The three items with the links: `queued-stop-skips-pending-token-revocation.md`, `read-notes-can-block-a-valid-turn.md`, and `stop-admission-refusal-precedence.md`. The six items that need a reverse line: `refused-turn-revocation-delays-other-threads.md`, `received-turns-lost-at-shutdown.md`, `stop-during-failure-skips-file-scan.md`, `stop-drops-detached-turn-saves.md`, `reconnects-resend-closed-repairs.md`, and `malformed-turn-drops-its-message-id.md`. `skills/plans/references/follow-up-items.md` and `skills/plans/scripts/follow-ups.sh` in the repository `Firna-AI/skills`.
- **Reason:** Earlier branches wrote the eight links, so they are outside the review scope of the branch that found them.

- **Terms:**
  - **Related link:** a line in the **Related** slot of a follow-up item that names another item and says what the link means.
  - **One-way link:** a Related link from one item to another whose **Related** slot does not name the first item.
- **Background:**
  - The shared `plans` skill lives under `skills/plans/` of the repository `Firna-AI/skills`. `AGENTS.md` of this repository names that repository `futex-ai/skills`.
  - "Writing an item" in `skills/plans/references/follow-up-items.md` says: "When two linked items stay apart, give each a **Related** line."
  - The script `skills/plans/scripts/follow-ups.sh` lists the open items with their scores. It does not check the Related links.
  - A scan must read two link forms. Most items write `plans/follow-ups/<name>.md`. `preserve-oversized-event-warnings.md`, `register-codex-org-skill-roots.md`, and `reuse-subagent-child-thread.md` write ``[`<name>.md`](<name>.md)``.
  - Three Related slots name the deleted item `item-rules-let-copied-facts-go-stale.md`. The scan skips a name with no file.
  - This scan, run from the repository root, prints each one-way link, one per line, as `<item> -> <linked item>`:

    ```sh
    python3 - <<'EOF'
    import pathlib, re
    items = {}
    for path in pathlib.Path("plans/follow-ups").glob("*.md"):
        names, inside = set(), False
        for line in path.read_text().splitlines():
            if line.startswith("- **"):
                inside = line.startswith("- **Related:**")
            if inside:
                for plain, linked in re.findall(r"follow-ups/([a-z0-9-]+\.md)|\[`?([a-z0-9-]+\.md)`?\]\(", line):
                    names.add(plain or linked)
        items[path.name] = names
    for item, names in sorted(items.items()):
        for name in sorted(names):
            if name in items and name != item and item not in items[name]:
                print(f"{item} -> {name}")
    EOF
    ```

  - On 2026-12-16, the scan printed the eight links of the Problem and no others.
- **Problem:** These eight links have no reverse line:
  - `queued-stop-skips-pending-token-revocation.md` links `refused-turn-revocation-delays-other-threads.md`, `received-turns-lost-at-shutdown.md`, `stop-during-failure-skips-file-scan.md`, and `stop-drops-detached-turn-saves.md`. None of them links back.
  - `read-notes-can-block-a-valid-turn.md` links `reconnects-resend-closed-repairs.md`, which does not link back.
  - `stop-admission-refusal-precedence.md` links `received-turns-lost-at-shutdown.md`, `refused-turn-revocation-delays-other-threads.md`, and `malformed-turn-drops-its-message-id.md`. None of them links back.
- **Impact if no action:** The worker of a linked item does not learn of the other item. Two branches can then change the same code with no plan for the order.
- **Root question:** How does each Related link of a follow-up item get its reverse line?
- **Options:**
  - **A.** Add the eight reverse lines by hand, each with its kind and its meaning. Cost: each line needs a read of both items, and a later one-way link stays possible. Effort: Small.
  - **B.** Add the scan to the `plans` skill, next to `follow-ups.sh`. A writer runs it by hand before the commit of an item. Run it once now, and add each reverse line that it lists, as A says. Effort: Small. Cost:
    - It changes the shared skill in `Firna-AI/skills`, so a branch of this repository cannot apply it.
    - The owner of that repository decides on a change of the skill, as option B of `plans/follow-ups/follow-ups-cite-docs-by-line.md` says.
    - On 2026-12-08, Cal answered D to the deleted item `item-rules-let-copied-facts-go-stale.md`, in commit `2a67997`. The skill kept its rules, and each change keeps such facts current by hand. So B needs the user.
  - **C.** Add the scan to `cargo xtask check` as a new check under `xtask/src/`. CI cannot run a script of another repository, so C needs its own scan in this repository. Cost: a new check in the gate needs the user. Effort: Medium, for the check and its tests.
  - **D.** Change nothing. Risk: the worker of a linked item can miss the other item. Effort: Small.
- **Left out:**
  - A rule that a writer must search for reverse links by hand. The rule already exists, and the eight links show that a rule alone does not hold.
  - A script that writes each reverse line. It cannot write the meaning of a link, which the item layout requires.
- **Wider fix:** C. It finds each one-way link at each pull request. B finds one only when a writer runs it.
- **Previous examples:** Commit `8376768` of 2026-12-08 added reverse lines that a fresh item check found missing, in `gateway-route-rule-lives-in-sidecar.md` and `long-docs-pass-the-length-target.md`.
- **Related:**
  - `plans/follow-ups/follow-ups-cite-docs-by-line.md`: a shared fix. Its option B also changes the shared `plans` skill. Its option C adds a link check of `docs/` and `plans/` to `cargo xtask check`, like option C here. One check can hold both.
  - `plans/follow-ups/follow-up-kinds-can-contradict-actions.md`: the same script and the same item. Its option C changes `skills/plans/scripts/follow-ups.sh`, next to which B here adds a scan. Its option A edits `received-turns-lost-at-shutdown.md`, as A here does. The later of the two branches keeps the edit of the other.
- **Recommendation:** A. It follows the answer D of Cal of 2026-12-08, which keeps such facts current by hand, and it needs no decision of the user. C best protects the codebase, and a new check in the gate needs the user.
- **Action:** fix after merge, apply A, because the links are outside the review scope of the branch that found them, and A changes no requirement.
