# Files and stats

This doc holds the requirements and the decisions in force for the file
reports and the stats of a runner. It covers the roots, the file reports,
the changed files of a turn, the reads, the watches, the attachments, the
optional reports, and the stats. The terms are those of the
[architecture doc](architecture.md#terms). The
[runner protocol](protocol.md) gives the envelope, the commands, and the
refusals.

## Roots

- The `roots` setting lists each root with an `id`, an absolute `path`,
  and an optional `base_branch`. The first root is the repository. Reason:
  one runner can then report a repository and other folders, such as
  notes.
- A root ID holds 1 to 32 lowercase ASCII letters, digits, and `-`. The
  runner does not start with an empty list, a repeated ID, or an invalid
  ID.
- Git data applies only to a root that is a Git work tree. Git data is the
  changes report, the change marks of the tree, the diffs, and the changed
  files of a turn.
- The base branch of a Git root is the `branch.<name>.gh-merge-base` Git
  setting of its current branch. Without it, the base branch is the
  `base_branch` of the root in the `roots` setting.
- The base commit is the merge base of `HEAD` and the base branch. The
  branch is `refs/remotes/origin/<branch>` when that reference exists.
- Without a base branch, the changes report lists only the changes against
  `HEAD`. A base branch that does not resolve fails the scan, as
  [Watches and scans](#watches-and-scans) says.
- The runner only reads Git. It fetches nothing, and it changes no branch,
  reference, setting, or index of the repository.

## Paths

- Each path is relative to its root, with `/` between its parts.
- A read or a diff resolves its path inside its root, also through links.
  A path into a `.git` folder gets `file_unavailable`.
- A path or a base branch keeps its real value, so that file commands can
  use it. When the [output filter](secrets.md#the-output-filter) changes
  such a value, the entry also carries `displayPath` or
  `displayBaseBranch` with the masked text.

## File reports

Three events carry the file reports of each root:

- `files.snapshot` is one part of a full report. Its `report` is `tree` or
  `changes`.
- `files.changed` is a delta of the tree.
- `files.unavailable` says that the last scan of the root failed. The
  backend keeps the last complete reports of that root.

| `files.snapshot` field | Report | Meaning |
| --- | --- | --- |
| `rootId`, `report`, `revision`, `partNumber`, `partCount` | Both | The report and the part. |
| `entries` | `tree` | Each entry: `path`, `name`, `kind`, and `change` or null. `kind` is `file` or `directory`. |
| `omittedEntryCount` | `tree` | The entries that the scan found and the report left out. |
| `baseBranch` | `changes` | The base branch, or null with no base. |
| `files` | `changes` | Each changed file: `path`, optional `previousPath`, `change`, `added`, `removed`, and `uncommitted`. |
| `summary`, `omitted` | `changes` | The `files`, `added`, and `removed` totals of the listed and of the omitted files. |
| `unpushedCommits`, `uncommittedFileCount` | `changes` | The commits that no remote branch holds, and the entries of `git status`. |

```json
{"type":"files.snapshot","rootId":"repo","report":"tree","revision":7,
 "partNumber":1,"partCount":1,"omittedEntryCount":0,
 "entries":[{"path":"src","name":"src","kind":"directory","change":null},
  {"path":"src/main.rs","name":"main.rs","kind":"file","change":"modified"}]}
```

- `change` is `added`, `modified`, `deleted`, `renamed`, or `untracked`.
- `uncommitted` marks a file with changes in the index or the work tree.
- The tree of a Git root lists the tracked files and the untracked files
  that Git does not ignore, with their folders. The tree of another root
  lists each entry except `.git` folders.
- `files.changed` holds `rootId`, `revision`, `changes`, and an optional
  new `omittedEntryCount`. Each change is an `upsert` of an `entry`, a
  `remove` of a `path`, or a `move` from a `previousPath` to an `entry`.
- An upsert of an unchanged entry says that the content of its path
  changed. So does a remove of a path that the tree does not list.
  Reason: the backend then reads that path again, and the tree does not
  grow.

### Parts and revisions

- The tree and the changes report of each root have their own revisions.
  A new stream starts each at 1 with a full report.
- Parts run from 1 to the fixed `partCount`, in order, from one captured
  state. A single or empty report has one part. The runner does not
  interleave revisions of one report.
- Each changes part repeats the base branch, the totals, and the counts.
  The `summary` counts the listed files of all parts.
- The backend uses a full report only after it stores each part. It keeps
  the last complete report while parts wait. A refused part, a newer full
  report, or a new stream drops the incomplete report.
- A full report has a newer revision than the last applied report of its
  kind. It can skip revisions.
- A delta has the next tree revision. It applies only after the previous
  revision is complete. A large update uses several deltas with
  consecutive revisions.
- When a scan sends both reports, the changes report goes first. Reason:
  the backend then knows the new base before it reads a diff again.

### Report limits

- A file event holds at most 256 KiB, or 262,144 bytes, of compact JSON.
  Its envelope also meets the [event limit](protocol.md#limits).
- A full tree holds at most 50,000 entries. A full changes report holds at
  most 1,000 files. A delta holds at most 512 changes. Each scan stays
  complete. Only the reports have limits.
- The tree keeps the files that the changes report lists first, each with
  its folders. The other entries follow in path order, the byte order of
  the UTF-8 paths.
- Of the room that is left, up to 5,000 entries go to the context folder,
  and the rest to the other entries. Each group gives the room that it
  does not use to the other.
- The changes report keeps the uncommitted files first, also the untracked
  ones, then the committed files. Path order applies in each group.
- The counts and the totals use the complete scan. The selection uses the
  real paths, so the output filter cannot change which entries stay.
- A tree that omits entries sends an update of its listed entries in one
  delta, or as one full tree. So the backend never sees a part of such an
  update.

## Changed files of a turn

- At the start of each turn, the runner records the state of each Git
  root. The `files` of `turn.completed` list each file that the turn
  changed, with `rootId`, `path`, optional `previousPath`, `change`,
  `added`, and `removed`.
- The list keeps at most 200 unique paths, and its JSON array holds at
  most 256 KiB. Entries stay whole. `omittedFileCount` is the full count
  minus the kept count.
- `filesUnavailable: true` says that the runner cannot tell which files
  the turn changed. With the mark, `files` is empty and
  `omittedFileCount` is 0. Without the mark, an empty list means no
  change.
- The mark comes in these cases:
  - a failed read
  - a restart that ends a started turn
  - a runner with no Git root
  - a read that takes more than 10 seconds
- The mark never changes the state of the end.
- A stopped turn also lists its files. The runner reads them after the
  agent process exits.

## Reads and diffs

- `files.read` holds `rootId`, `path`, and `maxBytes`. The runner answers
  with `files.read.result`, which holds the `commandId` and a result.
- A good result has `ok: true` and a `file` with `path`, `mediaType`,
  `sizeBytes`, `encoding`, and `content`. The `encoding` is `utf-8` for
  UTF-8 text, else `base64`.
- A failed result has `ok: false` and an `error` with `code` and
  `message`. The codes are `file_not_found`, `file_unavailable`, and
  `file_too_large`. A `file_too_large` error also gives `sizeBytes` and
  `limitBytes`.
- A read keeps at most 5 MiB, or 5,242,880 bytes, also when `maxBytes`
  asks for more.
- `files.diff` holds `rootId`, `path`, and an optional `baseBranch`. The
  runner answers with `files.diff.result`. A good result has a `diff`
  with `path`, `baseBranch`, `oldContent`, `newContent`, `patch`, and
  `binary`.
- Each version of a diff, and its patch, has the 5 MiB limit. A root that
  is not a Git work tree gives `file_unavailable`.
- A result that would pass the 8 MiB message limit of the transports gets
  `file_too_large`.
- Reads and diffs do not wait for scans. Their results are not events.

## Watches and scans

- The runner watches each root and scans it again after each change. It
  uses inotify on Linux and FSEvents on macOS.
- A root that the runner cannot watch gets `runner.warning` with the code
  `watch_unavailable`. The runner then scans that root every 10 seconds.
- The events of two scans of one root never interleave.
- A failed scan sends `files.unavailable`. It does not stop
  `runner.ready`. The next good scan sends full reports.
- `report.refresh` of kind `tree` or `changes` with a `rootId` scans that
  root again and sends a full report of that kind. When the root cannot
  be read, the answer is `files.unavailable`.

## Attachments

Gate: capability `attachments`. The runner takes the bytes of each
attached file over the connection.

- `attachment.put` holds `threadId`, `attachmentId`, `name`, `mediaType`,
  `sizeBytes`, `partNumber`, `partCount`, and `data`, the base64 text of
  the bytes of the part. A part holds at most 512 KiB, or 524,288 bytes.
- The folder is `files.attachments_dir`. Without it, the folder is
  `.context/attachments/` in the first root, when `files.context_folder`
  is on.
- An `attachmentId` holds only ASCII letters, digits, `_`, and `-`. The
  file goes to the folder, then `attachmentId`, then `name` reduced to one
  safe path part.
- The parts take effect in the order of the commands of their thread. So
  a later `turn` or `message` of that thread finds the complete file.
- The file shows at its path only after its last part, with its full
  size. A failed transfer leaves no file at that path.
- Part 1 starts a file again. A part that does not follow the previous
  part drops the incomplete file, with `runner.warning`. A part for a
  complete file changes nothing.
- A `turn` or a `message` that names an attachment checks that its file
  is at its path, with its size. A missing or incomplete file fails the
  turn with `attachment_missing`.
- After the text of the message, the agent gets one line: "The sender
  attached these files. Read each file, or the parts of a large file that
  you need, before you answer."
- Then one line for each file gives its absolute path, its name, its
  media type, and its size in bytes.
- Codex also gets each image of at most 25,000,000 bytes as image input.

## The context folder

Gate: setting `files.context_folder`, capability `contextFolder`.

- The runner adds `/.context/` once to the local Git exclude file of the
  first root. It makes `.context/` and `.context/attachments/` there.
- It keeps the existing exclude rules and tracked files. It leaves a file
  or link named `.context` alone. A failed step gives a warning, and the
  runner goes on.
- The tree of the first root also lists the untracked and ignored files
  of `.context/`. The changes report leaves them out.

## Listening ports

Gate: setting `ports.enabled`, on Linux only. Capability `ports`.

- `ports.updated` holds the full list in `ports`. Each port has `port`, a
  `name` or null, and a `folder` or null. A folder has `rootId` and
  `path`, which is empty for the root itself.
- The list holds each TCP port that listens on a wildcard or a loopback
  address, owned by the runner user. It holds at most 64 ports, in port
  order.
- A port joins the list after two scans in a row find it. It leaves after
  two scans in a row miss it. The runner scans every 2 seconds.
- The name is the file name of the program. For an interpreter, such as
  `node` or `python3`, it is the file name of the script, or the module
  after `-m`. The next word joins it only when it has 1 to 20 lowercase
  letters and hyphens. Reason: a later word can hold a secret.
- The folder is the working folder of the process inside a root.
- The scan reads no process environment, and sends no request to a server.
- The runner never cuts a label. A label that does not fit the 512 KiB
  budget of the report becomes null.
- The runner sends the list when it changes, once after each connect, and
  for `report.refresh` of kind `ports`.

## Skills

Gate: setting `skills.enabled`. Capability `skills`.

- `skills.updated` holds a `claude` list and a `codex` list. Each skill
  has `name`, `description`, and an optional `manualOnly`. The report
  holds no path.
- The Claude list holds each `.claude/skills/<folder>/SKILL.md` of the
  first root. The front matter gives the name and the description, else
  the folder name and the first line of text.
- `disable-model-invocation: true` sets `manualOnly`. A skill whose
  `user-invocable` is not true stays out.
- The Codex list is the `skills/list` answer of `codex app-server` in the
  first root. With no answer in 5 seconds, it holds each `SKILL.md` with a
  `description` below `.agents/skills` and `.codex/skills`, to a depth of
  6 folders.
- Each list keeps the first 200 skills in name order. A name with white
  space, a control character, or more than 256 characters stays out. A
  `SKILL.md` of more than 1 MiB stays out too.
- A description of more than 4,096 characters goes as an empty string. A
  description that does not fit the 512 KiB budget of the report becomes
  empty too.
- The runner sends the report after each connect, after each change of a
  list, and for `report.refresh` of kind `skills`.
- `skill.read` holds `agent`, `name`, and `maxBytes`. `skill.read.result`
  holds the `commandId`, and `ok` with the `text` of the `SKILL.md`, or an
  `error`. The codes are `skill_not_found`, `skill_too_large`, and
  `skill_unavailable`. A read keeps at most 1 MiB.
- A skill text is `/` and a skill name at the start of the message text,
  or after white space, outside code. Codex gets one skill input item with
  the `SKILL.md` path for each distinct such skill of its list.
- Claude gets the text unchanged, and runs each skill text itself.

### Org skills

Gate: Cargo feature `org-skills`, with the setting
`org_skills.repository`, the HTTPS URL of a public Git repository of
skills. The setting `org_skills.trusted` is off by default.

- The runner copies the repository at its start and every 5 minutes. The
  copy uses no credential. A failed copy gives a warning, and stops no
  start and no turn.
- A skill folder holds a `SKILL.md`. Skill folders are at any depth under
  the top-level `skills` folder. Without that folder, they are the
  top-level folders. A top-level `SKILL.md` makes the repository one
  skill.
- Only skill folders reach the agents. No hook, MCP server, agent,
  command, settings file, or rules file of the repository reaches them.
  No front matter key that runs code or grants tools reaches them.
- The runner removes each link that leaves the copy or points nowhere.
- No inline shell command of an org skill runs. When
  `org_skills.trusted` is on, Claude runs them, and Codex still does not.
- A skill of the first root wins over an org skill with the same name. Of
  two org skills with one name, the first in path order wins.
- A new or changed skill reaches a thread at its next turn. The skills
  report lists the org skills too.

## Stats

- `stats.updated` holds `sampledAt`, `source`, `cpu`, `memory`, and
  `disks`. `source` is `cgroup` or `host`.
- `cpu` holds `usedCores`, the mean number of cores in use since the
  previous sample, and `limitCores`. `usedCores` is null in the first
  sample.
- `memory` holds `usedBytes` and `limitBytes`. `disks` holds `rootId`,
  `totalBytes`, and `availableBytes` for each root.
- On Linux, the runner reads the cgroup v2 limits and use first, then
  `/proc`. It reads each disk with `statvfs`. Reason: in a sandbox, the
  cgroup limit is the real limit.
- On macOS, the runner reads `sysctl` and `statvfs`, and `source` is
  `host`.
- A value that the runner cannot read is null.
- `stats.interval_seconds` sets the interval, 30 seconds by default. A 0
  turns off the timer.
- The runner sends timed stats only while a connection is open. It also
  sends stats after each `welcome` and for each `stats.read`.

## The boat feature

Gate: Cargo feature `boat`, with the setting `boat.restore_marker`. Its
default is `/run/agent-runner/restore-ended`.

- After a start from a saved snapshot, a provider can restore the disk in
  the background. A watch from before the end of that restore misses
  later edits.
- The runner checks for the marker file once a second. When the file
  appears, the runner watches each root again and scans each root once.
- A marker that exists when the watches start changes nothing.
