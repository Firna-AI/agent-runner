# One busy login delays other idle renewals

- **Severity:** Medium. **Likelihood:** Rare. **Effort:** Medium. **Confidence:** High. **Harder later:** No.
- **Kind:** Fix after merge.
- **Added:** 2026-12-01, from branch `calummoore/agents-panel-agent-runner-sidecar-stores-ut3e`, review finding 10 of round 2.
- **Location:** `crates/runner-sidecar/src/oauth/renewal.rs`, `OAuth::renew`, the loop that awaits the whole batch with `join_all`. `crates/runner-sidecar/src/oauth/rotation.rs`, the 60-second wait for the rotation right. `crates/runner-sidecar/README.md`, the sentence that `renew_logins` checks every 30 seconds.
- **Reason:** The defect needs a held rotation right and a second login near expiry at the same time, and the fix stays inside the gateway with no API change.

- **Terms:**
  - **Idle renewal:** `Gateway::renew_logins()`, a loop that refreshes the OAuth logins that the login store names, also when no request uses them.
  - **Rotation right:** the lock that a login store gives one gateway at a time to refresh one login. A gateway waits at most 60 seconds for it.
- **Background:**
  - Every 30 seconds, idle renewal reads the logins that `LoginStore::renewable_logins()` names and checks each one.
  - It runs the checks of one tick together and awaits the whole batch before it waits for the next tick.
  - A login whose rotation right another gateway holds can wait 60 seconds. A save retry on another gateway holds the right that long.
  - The tick also prunes the rotation state of removed logins.
- **Problem:** One login that waits 60 seconds delays the next check of every other login. A login with 61 seconds left at the start of the batch misses its next check and can expire before idle renewal refreshes it.
- **Impact if no action:** A login can expire while idle. Its next request then waits for an on-demand refresh. No request fails for this reason alone.
- **Root question:** How does idle renewal renew each named login before it expires when the work for another login is slow?
- **Options:**
  - **A.** End the batch wait at the next tick, and let started rotations finish. A login that waits can lose its place again at each tick. Effort: Small.
  - **B.** Keep the tick independent of the work. Keep at most one renewal for each login in flight, inside the `renew_logins` future, for example in a `FuturesUnordered` with a set of IDs. Keep the prune on each tick. Test a held right with the paused tokio clock, and require a second login to refresh at the next tick. Effort: Medium.
  - **C.** Schedule each login from its own expiry. This adds schedule state that must follow store changes. Effort: Large.
  - **D.** In renewal only, wait about 1 second for a busy right and skip the login until the next tick. Requests keep 60 seconds. This changes the doc sentence that the same limit applies to renewal, so it needs the user. A slow provider or store call can still delay the batch. Effort: Small.
  - **E.** Give renewal its own lead time, for example 5 minutes. One login still delays the others. Effort: Small.
- **Left out:** A shorter wait for requests. It refuses requests that the holder's refresh would serve in time, and the batch still waits.
- **Wider fix:** B. It keeps the 30-second cadence for every cause of a slow login.
- **Previous examples:** `plans/follow-ups/refused-turn-revocation-delays-other-threads.md`, where a slow revocation call delayed independent work.
- **Recommendation:** B. It keeps the cadence and changes no API and no protocol doc.
- **Action:** fix after merge, apply B, because the defect is rare and the fix needs no API change.
