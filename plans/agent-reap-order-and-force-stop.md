# Agent reap order and force stop

Status: Active. On branch `calummoore/mokly-connect-207-a-agent-runner-force-kkh6`,
no pull request yet. The pull request that completes the work deletes this
plan, as the `plans` skill says.

The runner starts each agent process in its own process group. It signals
that group by its number at each stop. `Process::close` in
`crates/runner-agents/src/process.rs` reaps the agent process, the group
leader, before the 5-second `SIGKILL`. `Drop` sends `SIGKILL` after a reap
that a cancelled close can already have done. After the reap, a new process
group of the same user can take the number, so a late signal can reach an
unrelated process. `Drop` also deletes the private process folder at once,
while the process can still run. And a host program that embeds the runner
cannot end every agent process at once and learn when each one has exited.

This change keeps each group leader unreaped until the final group signal of
each stop, and it adds a force stop for host programs. It does not move
blocking work off the async thread, add the non-UTF-8 launch adapter of
Mokly item 297, or change the runner protocol on the wire. It does not add a
wait for the other group members after the final signal. The follow-up item
[wait-for-escalated-agent-descendants.md](follow-ups/wait-for-escalated-agent-descendants.md)
keeps that work.

Contract owners:

- [Turns and agents](../docs/turns-and-agents.md#agent-programs-and-processes).
- The [runner-agents README](../crates/runner-agents/README.md).
- The [runner-cli README](../crates/runner-cli/README.md#embed-the-runner).

## Decisions

- **Decision 207 A of the Mokly connect plan, Cal, 2026-12-04.** In
  agent-runner, keep the group leader of each agent unreaped until the final
  group signal (`waitid` with `WNOWAIT`), with a new end condition for the
  25 ms empty-group loop. So each stop reaches only the processes of that
  agent, on every stop path. Source: item 307 of the Milestone 6 re-review of
  that plan, at `crates/runner-agents/src/process.rs:64-88` of `ae0c8c4`. Not
  chosen: B, Mokly's process-tree guard through a new launcher interface. C,
  one shared Unix process-ownership library. D, a hidden holder process that
  leads each agent's group. Left out: a check of the group just before the
  signal, because a race stays, and no group signal after the leader exits,
  because orphans stay. Previous example: Mokly commit `63f827c2b`.
- **The force stop, the follow-up of Mokly item 301, 2026-12-04.** Decision
  207 A puts the reap order in the same change as this follow-up. Cal's brief
  of 2026-12-04 asks for "a force-stop operation that a host calls to end
  every agent's process group at once and that returns only after each agent
  process has exited". Mokly's `connect` calls it on a second stop signal,
  before it deletes its run folder (Mokly items 323 D, 324 C, and 329). Cal's
  go-ahead of 2026-12-01 allows the change and its merge in agent-runner.

## Design

My calls of 2026-12-04, under the decision test, marked as my calls:

1. **The runner owns every wait and reap of the leader.** My call. The driver
   still builds a `tokio::process::Command`. `Process::spawn` turns it into a
   `std::process::Command` with `into_std`, starts it, and wraps the pipes
   with `ChildStdin::from_std` and `ChildStdout::from_std`. Reason: Tokio's
   `Child` reaps in `wait`, and its orphan queue reaps after a drop, outside
   the order that decision 207 A needs.
2. **One final `SIGKILL` ends every stop path.** My call, from decision 207
   A. The graceful close, the 5-second deadline, the drop of an unfinished
   process, and the force stop each end with one `SIGKILL` to the group
   while the leader is unreaped. The graceful close sends it also when the
   group has ended. One lock for each process holds an "open" mark. Each
   group signal takes the lock and checks the mark. The final signal closes
   the mark. The reap comes only after the mark is closed. Reason: then no
   path, the force stop included, can signal after the reap. After a reap
   by a waiter outside the runner, design call 10 applies: no signal.
3. **The new end condition of the 25 ms loop.** My call. The loop ends when
   the leader has exited and no member of the group, other than zombies,
   accepts signal 0. The exit check is `waitid` with `WEXITED`, `WNOWAIT`,
   and `WNOHANG`. A report of a stop or a continue is no exit, because macOS
   gives such reports to a wait for `WEXITED` alone. On Linux, a successful
   `kill(-group, 0)` is followed by a scan of `/proc` for a member of the
   group that is not a zombie and that accepts `kill(pid, 0)`. On macOS,
   `kill(-group, 0)` alone decides, because the kernel answers `EPERM` when
   no member other than zombies takes the signal. A platform trait holds the
   check, as the [architecture doc](../docs/architecture.md#platforms) asks.
   Reason: Linux counts the zombie leader in a group signal. A probe on Linux
   6.8 on 2026-12-04 showed a successful `killpg(group, 0)` with only the
   zombie leader left, and the state `Z` in `/proc/<pid>/stat`. When `/proc`
   cannot be read, the loop waits until the deadline. Not checked on macOS:
   CI runs on Linux only.
4. **After the final signal, the stop waits for the leader to exit, with no
   deadline, as before.** My call. Then it reaps the leader. Only then does
   it remove the private process folder and release the storage. Reason: the
   runner-agents README promises the removal of the credentials after the
   process exit.
5. **A drop of an unfinished process.** My call. The drop sends the final
   signal at once. A named thread then waits for the exit, reaps the leader,
   and removes the private folder. When the thread cannot start, the drop
   warns through `tracing` and waits in place. Reason: a drop runs also
   while a Tokio runtime shuts down, and then a new task never runs.
6. **The public force stop.** My call, for the API that the brief asks for:
   - `runner_agents::AgentProcesses`: a cloneable handle for the agent
     processes of one or more drivers, with `Default`.
   - `AgentProcesses::force_stop(&self)`: an async function. It sends
     `SIGKILL` to the group of each live agent process of the handle at once.
     It returns after each of these agent processes has exited and been
     reaped, and after the runner has tried to remove its private folder.
     Design call 11 of 2026-12-05 replaces "its private folder is removed".
     A second call does the same.
     A dropped call keeps its kills, and the cleanup goes on.
   - `Driver::with_processes(self, processes: AgentProcesses) -> Self`: the
     driver starts its agent processes in that handle.
   - `runner_cli::Composition::with_agent_processes(self, processes:
     AgentProcesses) -> Self`, and a re-export of `AgentProcesses` from
     `runner-cli`, so a host needs no direct `runner-agents` dependency.
   Reason: `Composition` creates the driver inside `run`, and Mokly makes a
   new `Composition` after each early exit, so the host must own the handle.
7. **A force stop refuses no later start.** My call of 2026-12-05, which
   replaces my call of 2026-12-04 that refused each start after a force
   stop with `AgentError::Failed`. Reason: Cal's process rule of 2026-12-05
   (agents-panel decision 181 C) keeps each new rejection for Cal, and the
   brief does not ask for one. The follow-up item
   `force-stop-allows-later-agent-starts.md` keeps the question.
8. **The protocol doc states the `SIGKILL` at once when no close runs.** My
   call, from the docs work of Milestone 1, which asked whether this needs
   the user. Reason: decision 207 A asks for a final group signal on every
   stop path, and `Drop` on `main` already sends `SIGKILL` at once. So the
   sentence states a covered requirement and changes no behaviour.
9. **Two docs grow past the length target without a split.**
   `docs/turns-and-agents.md` grows from 240 to 253 lines, and
   `docs/architecture.md` from 258 to 260 lines. My call. Reason: the brief
   keeps this change narrow, and the follow-up item
   `long-docs-pass-the-length-target.md` already plans one branch that
   splits the long docs. This change adds the turns doc and the new numbers
   to that item.
10. **After a foreign reap, the runner sends no group signal.** My call of
    2026-12-05, inside decision 207 A, from review finding 381. When a
    waiter outside the runner reaps the leader first, the runner cannot
    know that the group number still belongs to the agent. So it closes
    the group signals without the final `SIGKILL`. The follow-up item
    `host-reap-skips-final-group-signal.md` asks Cal for a host rule or
    another signal path.
11. **The force stop tries to remove the private files, and a failed
    removal gives a warning.** My call of 2026-12-05, from review finding
    380. The removal stops at its first error, as on `main`, so the force
    stop text of the docs no longer promises the removal. The follow-up item
    `private-folder-removal-stops-at-first-error.md` takes a removal that
    repairs the folder and continues.

The requirements that the tests protect, with the break that each catches:

- No stop path sends a group signal after the reap of the leader. Stop
  paths: the graceful close that ends early, the graceful close at the
  5-second deadline, the drop of an unfinished process, and the force stop.
  Break: the reap order on `main`.
- Each stop path sends one final `SIGKILL` while the leader is unreaped,
  unless a waiter outside the runner reaped the leader first (design call
  10). Break: no final signal when the group ended after `SIGTERM`.
- The 25 ms loop ends when the leader has exited and only zombies stay.
  Break: the old end condition, which counts the zombie leader on Linux.
- The private folder goes only after the leader has exited, also after a
  drop. Break: `Drop` on `main`.
- The force stop kills every live agent group. It returns only after each
  exit, each reap, and each removal attempt, and a folder that the runner
  can remove is gone by then. Break: a return before an exit.
- A host reaches the force stop through `Composition`. Break: a
  `with_agent_processes` that does not reach the driver.

## Milestone 1: Documentation and protocol

Depends on: none

- [x] State the requirements and the decision in force in
      `docs/turns-and-agents.md`, under "Agent programs and processes": the
      final group signal of each stop, the reap after it with its reason, the
      removal of the private files after the exit, and the force stop of a
      host program.
- [x] Name the process group check among the platform traits of
      `docs/architecture.md`, if the implementation adds one.

## Milestone 2: Reap order and force stop

Depends on: none

- [x] Spawn through `std::process::Command`, and keep the leader unreaped
      until the final group signal on every stop path.
- [x] Add the end condition of the 25 ms loop behind a platform trait, with
      the Linux `/proc` check and the macOS signal check.
- [x] Remove the private process folder only after the exit and the reap,
      also on the drop path.
- [x] Add `AgentProcesses` with `force_stop`, `Driver::with_processes`, and
      `Composition::with_agent_processes` with its re-export.
- [x] Unit tests of the reap order on each stop path, behind a mocked
      platform boundary, with the release-order method and no sleep.
- [x] Integration tests of the force stop with fixture processes, through
      `runner-agents` and through `Composition`.
- [x] Update the location lines of the follow-up item
      `wait-for-escalated-agent-descendants.md` for the moved code.

## Milestone 3: READMEs

Depends on: 2

- [x] Update `crates/runner-agents/README.md` and
      `crates/runner-cli/README.md`: the force stop, the stop order, the
      embedding example, and Key Code.

## Milestone 4: Verification, commit, review, and pull request

Depends on: 1, 2, 3

- [x] Run the targeted tests, each new asynchronous test 10 times, and the
      complete gate `cargo xtask check`.
- [x] Commit with Conventional Commits and push the branch.
- [x] Review the complete local diff against `origin/main` with the
      `implementation-review` skill after the push. Report the findings,
      then apply the fix rule: fix the `fix now` findings, record follow-up
      items under `plans/follow-ups/` for the rest, re-review once, and
      report.
- [ ] Delete this plan when the `plans` skill says, under "Deleting the
      plan".
- [ ] Open the pull request. Its description gives the decisions and the
      design calls of this plan with their dates, a permalink to this plan,
      and the follow-up items that the change adds.
- [ ] Merge the pull request into `main` when CI passes and no finding waits
      for the user.

## Post-merge follow-up (non-blocking)

- [ ] Run the stop paths once on macOS: the end condition of the 25 ms loop
      and the force stop. CI runs on Linux only.
