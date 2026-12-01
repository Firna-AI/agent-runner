# Optional reports

This doc holds the requirements and the decisions in force for the
optional reports of a runner. It covers the listening ports, the skills,
and the org skills. Each one has a gate, and each gate is off by default.
The terms are those of the [architecture doc](architecture.md#terms). The
[runner protocol](protocol.md) gives the capabilities and the refusals.
[Files and stats](files-and-stats.md) gives the roots.

## Listening ports

Gate: setting `ports.enabled`, on Linux only. Capability `ports`.

- `ports.updated` holds the full list in `ports`. Each port has `port`, a
  `name` or null, and a `folder` or null. A folder has `rootId` and
  `path`, which is empty for the root itself.
- The list holds each TCP port that listens on a wildcard or a loopback
  address, owned by the runner user. The runner keeps the first captured
  entry for each port number. The list holds the first 64 distinct ports
  in port order.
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
- A report that answers `report.refresh` includes `refreshCommandId` with
  that request's `commandId`. Other reports omit it.

## Skills

Gate: setting `skills.enabled`. Capability `skills`.

- `skills.updated` holds a `claude` list and a `codex` list. Each skill
  has `name`, `description`, and an optional `manualOnly`. The report
  holds no path.
- The Claude list holds each `.claude/skills/<folder>/SKILL.md` of the
  first root. The front matter gives the name and the description, else
  the folder name and the first line of text.
- `disable-model-invocation: true` sets `manualOnly` to true. A skill
  whose `user-invocable` is not true stays out.
- The Codex list is the `skills/list` answer of `codex app-server` in the
  first root. With no answer in 5 seconds, it holds each `SKILL.md` with a
  `description` below `.agents/skills` and `.codex/skills`, to a depth of
  6 folders.
- Each list keeps the first captured entry for each skill name. It holds
  the first 200 distinct skills in the UTF-8 byte order of their names.
  A name with white space, a control character, or more than 256
  characters stays out. A `SKILL.md` of more than 1 MiB stays out too.
- A description of more than 4,096 characters goes as an empty string. A
  description that does not fit the 512 KiB budget of the report becomes
  empty too.
- The runner sends the report after each connect, after each change of a
  list, and for `report.refresh` of kind `skills`.
- A report that answers `report.refresh` includes `refreshCommandId` with
  that request's `commandId`. Other reports omit it.
- `skill.read` holds `agent`, `name`, and `maxBytes`. `skill.read.result`
  holds `commandId` and `ok` at its top level. With `ok: true`, it holds
  the `text` of the `SKILL.md`. With `ok: false`, it holds an `error`.
- The `error` holds `code` and `message`. The codes are `skill_not_found`,
  `skill_too_large`, and `skill_unavailable`. A read keeps at most 1 MiB.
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
