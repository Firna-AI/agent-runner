# A base mode change leaves stale diffs

- **Severity:** Medium. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Fix after merge.
- **Added:** 2026-11-28, from branch `calummoore/rust-agent-runner-normalization-93nr`, review finding 541 of round 4, option B. The round 4 check confirmed it and kept B. It also named a small alternative C with no description, so this item has no option C.
- **Location:** `crates/runner-files/src/git/changes.rs:25`, `old_blobs`, with the record of each old blob ID at `:93` to `:95`. `crates/runner-core/src/file_service.rs:139`, the `old_blobs` of a tree capture. `crates/runner-core/src/runtime/file_updates.rs:109`, `tree_delta`, with the comparison of old blobs at `:118`. `crates/runner-files/src/git/diff.rs:65`, `old_version`, with the old mode at `:83`, and `:88`, `render_patch`, which picks a rename source. `crates/runner-files/tests/file_replies.rs:127`, `moving_the_same_base_upserts_diffs_with_different_old_blobs`, with its rename at `:148` to `:153`. `crates/runner-files/src/git/mod.rs:124`, `detect_renames`. `docs/files-and-stats.md:89` to `:91`.
- **Reason:** A fresh read of the diff is already correct, and one shared descriptor crosses the scan of the watch and the diff reply.

- **Terms:**
  - **Base version:** the Git version of a file against which the runner compares the working file.
  - **Blob ID:** the Git ID of the bytes of a file. It does not cover the executable bit.
  - **Tree delta:** a `files.changed` event that updates the tree or tells the backend to read a path again.
- **Background:**
  - `docs/files-and-stats.md:89` to `:91` say that a change to the old Git content of a changed path triggers a tree delta, so that the backend reads the diff again. The line does not say whether the mode counts as old Git content.
  - A diff reply uses the bytes and the mode of the base version. `old_version` reads both, so a reply shows a change of the executable bit.
  - The changes scan records the old blob ID of each changed path in `old_blobs`. It does not record the old mode.
  - `tree_delta` adds each path whose old blob ID changed between two scans to the touched paths, so the backend reads its diff again.
  - A base commit can change only the executable bit of a file. The blob ID, the changes report, and the tree entry then stay the same.
  - The test `moving_the_same_base_upserts_diffs_with_different_old_blobs` covers a base move with different bytes. It also removes `before` and writes an untracked `after`, which `detect_renames` pairs, so the diff of `after` shows `before` as its old version.
- **Problem:** A move of the base across a change of only the executable bit sends no reread for that path. A scratch probe moved the base across such a change: a fresh read showed the mode lines gone, and the tree delta named only an unrelated marker path.
- **Impact if no action:** A backend can keep showing a change of the executable bit that the current diff no longer holds.
- **Root question:** How can a watch tell the backend whenever the base version changes the diff of a file?
- **Options:**
  - **A.** Compare the old mode together with the old blob ID. Extend the base-movement test with a base commit that changes only the mode. The diff reply still picks its rename source on its own, in `render_patch`, so the watch and the reply can compare different old versions. Effort: Small.
  - **B.** Give the watch comparison and the diff reply one descriptor of the base version: the old path, the object ID, and the mode. Use it also when a diff picks a rename source. Extend the base-movement test with a base commit that changes only the mode of a path, and one that changes only the mode of the rename source `before`. Name the mode in `docs/files-and-stats.md:89`, because the diff shows it. Effort: Medium.
- **Left out:** A reread of every changed path after each base commit makes the backend read again each diff that stayed the same. So two targeted approaches keep the current meaning of the delta.
- **Wider fix:** B. The watch and the reply then use the same inputs to name a base version, so a later input of the diff reaches both.
- **Previous examples:** Commit `dcbeea1` made the diff render from the captured versions. Commit `2f0a260` added the old blob IDs to the watch for an earlier base move.
- **Recommendation:** B. It covers the mode change that the probe reproduced, and it prevents the same gap when the diff uses other inputs of the base.
- **Action:** fix after merge, apply B, because a fresh read of the diff is correct today, and the shared descriptor crosses the scan and the reply.
