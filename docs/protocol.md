# Runner protocol

This doc holds the requirements and the decisions in force for the
connection between a runner and its backend. It covers the wire format,
the handshake, the outbox, the refusals, the threads, the commands, the
events, the turns, the agents, and the limits. The terms are those of the
[architecture doc](architecture.md#terms). These docs give the messages
of their areas:

- [Files and stats](files-and-stats.md): file reports, reads, diffs,
  attachments, the optional reports, and stats.
- [Secrets](secrets.md): secret requests, backend tool calls, and the
  output filter.
- [Credential sidecar](credential-sidecar.md): the turn credential and how
  the agents reach the gateway.
- [Updates](updates.md): `update.check`.

## Wire format

- Each message is one JSON object in UTF-8. Its `type` field names it.
- Field names use camelCase. A type is lowercase words joined by dots,
  such as `turn.completed`.
- Integers are JSON numbers from -(2^53 - 1) to 2^53 - 1. Counts are never
  negative.
- Dates are Unix milliseconds. Decimal measures are JSON numbers. IDs are
  non-empty strings.
- A reader ignores each field that it does not know. Reason: a new
  optional field then needs no new protocol version.

## Transports

One protocol runs over each transport (Decision 3). The
`connection.transport` setting is `websocket`, `stdio`, or `unix`.

- WebSocket is the default. The runner dials out to the URL of the
  `connection.url` setting. Reason: a runner behind NAT can still connect.
- The URL uses `wss`. It uses `ws` only for a loopback host.
- The upgrade request carries the runner token as a bearer token in
  `Authorization`. The runner reads the token from the file of the
  `connection.token_file` setting. Each text frame holds one message.
- With stdio, a host program starts the runner. Commands come on standard
  input. Events and replies go to standard output. Logs go to standard
  error.
- With a Unix socket, the runner connects to the path of the
  `connection.socket` setting.
- On stdio and on a Unix socket, each line holds one message in compact
  JSON. These transports carry no runner token, because the host program
  owns the pipe or the socket file.
- Each transport takes messages of up to 8 MiB, or 8,388,608 bytes.
- After a failed or dropped connection, the runner connects again. The
  first delay is 1 second. Each later delay doubles, up to 30 seconds. A
  `welcome` resets the delay.
- The end of standard input ends a stdio runner, as a shutdown does.

## Handshake

The runner sends `hello` first. The backend sends nothing before it, and
answers with `welcome`. The runner takes commands only after `welcome`.

| `hello` field | Type | Meaning |
| --- | --- | --- |
| `protocolVersion` | integer | The protocol version of the runner. |
| `runnerId` | string | The ID of the `runner.id` setting. |
| `streamId` | string | The stream of the state file. |
| `processStartId` | string | A new random ID at each start of the runner process. Reconnects keep it. |
| `release` | object | The `version`, `target`, and `features` of the running build. |
| `agents` | array | Each usable agent, with `agent`, the program `version`, and its `loginKinds`. |
| `roots` | array | The ID of each root. The repository comes first. |
| `capabilities` | array | The capabilities that the runner offers. |
| `extensions` | array | The extension names that the runner offers. |

| `welcome` field | Type | Meaning |
| --- | --- | --- |
| `protocolVersion` | integer | The version of this connection, equal to the version of `hello`. |
| `acceptedProtocolVersions` | array | Each protocol version that the backend accepts. |
| `streamId` | string | The stream of `hello`. |
| `confirmedThrough` | integer | The highest event number of the stream that the backend stored, or 0. |
| `capabilities` | array | The offered capabilities that the backend accepts. |
| `extensions` | array | The offered extensions that the backend accepts. |
| `tools` | array | The [backend tools](secrets.md#backend-tools). |

```json
{"type":"hello","protocolVersion":1,"runnerId":"runner-7f3a",
 "streamId":"0b9c2e4a","processStartId":"6f1d8a20",
 "release":{"version":"1.4.0","target":"x86_64-unknown-linux-musl","features":["boat"]},
 "agents":[{"agent":"claude","version":"2.1.318","loginKinds":["token","api-key"]}],
 "roots":["repo","notes"],"capabilities":["attachments","skills","update"],
 "extensions":[]}
```

```json
{"type":"welcome","protocolVersion":1,"acceptedProtocolVersions":[1],
 "streamId":"0b9c2e4a","confirmedThrough":41,
 "capabilities":["attachments","skills"],"extensions":[],"tools":[]}
```

- The receiver gives the runner ID, the release, and the runner token of
  a WebSocket connection to the backend. The backend decides whether it
  accepts the runner.
- A backend that does not accept the runner or its version closes the
  connection with no `welcome`.
- After each `welcome`, the runner sends a full report of each root and
  one `stats.updated`, then `runner.ready`. It takes commands before
  `runner.ready`.

## Versions

- This doc defines protocol version 1.
- A change that a reader of the previous version cannot read gets a new
  version. A new optional field or a new capability needs none.
- The receiver accepts each version that it supports, and closes the
  connection on any other.

## Capabilities

| Capability | Gate | Adds |
| --- | --- | --- |
| `attachments` | `files.attachments_dir` set, or `files.context_folder` on | `attachment.put` |
| `contextFolder` | `files.context_folder` | Context folder entries in the tree report |
| `ports` | `ports.enabled`, on Linux | `ports.updated` |
| `skills` | `skills.enabled` | `skills.updated`, `skill.read`, and the Codex skill input |
| `update` | `update.enabled`, on Linux | `update.check` |

- The runner offers a capability only when its gate is on.
- The runner sends the events of a capability only when the `welcome`
  accepts it.
- The backend sends the commands of a capability only when the `hello`
  offers it.

### Extensions

- An extension is a set of commands and events of an adopter
  (Decision 1). Its message type is `ext.`, the extension name, a dot,
  and its own name, such as `ext.acme.title.updated`.
- An extension is active when the `hello` offers it and the `welcome`
  accepts it. Neither side sends a message of an extension that is not
  active.
- Extension events use the outbox, its numbers, and its confirms. The
  receiver gives them to the extension handler of the backend, never as
  thread events.
- The runner gives each extension command to its extension handler, in
  the order of arrival.

## The outbox

The runner sends each event in an envelope:

| Field | Type | Meaning |
| --- | --- | --- |
| `type` | string | Always `event`. |
| `streamId` | string | The stream. |
| `eventNumber` | integer | 1 for the first event of the stream, then 1 more for each event. |
| `occurredAt` | date | When the runner made the event. |
| `event` | object | The event, with its own `type`. |

- The runner saves each event in the state file before it sends it. A
  failed save sends nothing.
- The backend sends `confirm` with `streamId` and `throughEventNumber`: the
  highest number that it stored with no gap. The runner then removes each
  event through that number from the outbox.
- After each `welcome`, the runner removes each event through
  `confirmedThrough`. It then sends each later event in number order, with
  its first number and payload.
- A dropped connection loses no event. A resent event shows once: the
  receiver confirms an event at or below its cursor again, and does not
  give it to the backend again.
- An event number above the cursor plus 1 is a gap. The receiver then
  closes the connection with no confirm. A storage failure of the backend
  does the same. The event stays in the outbox.
- A new state file starts a new stream with a new ID.
- A `welcome` whose `confirmedThrough` is above the last event number of
  the stream makes the runner start a new stream. Reason: a restored copy
  of an old state file must not reuse numbers that the backend stored.
- File results and skill reads are replies outside the outbox. A reply
  goes only on the connection of its request. A lost reply is not sent
  again.

## Refusals

The receiver refuses an event for good for one of three reasons:

- `too_large`: the envelope passes the event limit.
- `invalid`: the receiver cannot read the event, or does not know its type.
- `turn_not_active`: the event names a turn that the backend does not
  know. The backend knows each turn that it sent, and each subagent turn
  after its `turn.started`.

These rules apply to a refusal:

- The receiver stores one refusal marker before it confirms the event. The
  marker names the stream, the event number, the event type, and the
  reason. An unreadable type shows as `unknown`. The marker never copies
  the payload.
- A confirmed marker advances the cursor, so one bad event never blocks
  the stream. A duplicate gives no second marker.
- A refused `turn.completed` or `turn.failed` still ends its turn.
- A refused `tool.detail.part` gives a marker with the type `tool.updated`.
- A late event of a turn that started and ended is not refused. The
  backend stores it in that turn. It never reopens the turn or changes its
  end. Reason: after a reconnect, the runner resends the unconfirmed
  events of ended turns.
- After the receiver refuses a full file report, a tree delta, a
  `ports.updated`, or a `skills.updated`, it sends one `report.refresh`
  of that kind. A refused delta asks for a full tree. Each kind has at
  most one open request.
- When the receiver refuses the replacement too, the repair fails. That
  marker carries `repairFailed: true`, and no new request follows.

## Threads

- A thread is one conversation of one agent. The backend makes each
  thread ID and each turn ID. Reason: the backend owns the order of user
  input.
- The agent of a thread never changes. A thread runs at most one turn at a
  time.
- Each command and event of a thread names it in `threadId`.
- Each subagent of a running agent gets a thread of its own (Decision 6).
  The runner makes its ID, unique in the stream. It sends
  `thread.started` with `parentThreadId` and `parentTurnId` first.
- A subagent thread is read-only. The backend sends it no command. The
  runner ignores such a command and sends `runner.warning`.
- Each subagent run is one turn of its thread, with a turn ID that the
  runner makes. It gets exactly one end. The end of a parent turn first
  ends each open turn of its subagent threads.

## Commands

Each command has `type` and `commandId`. The backend can send a command
again after a reconnect, with the same `commandId`. A repeated
`commandId` changes nothing in one runner process. After a restart, the
turn records keep a resent `turn` or `stop` from acting twice.

| Command | Fields | Effect |
| --- | --- | --- |
| `turn` | `threadId`, `turnId`, `choice`, `message`, `credential`, and optional `attachments`, `instructions`, `commitAuthor`, `mcpServers`, `notices` | Starts a turn. |
| `message` | `threadId`, `turnId`, `message`, optional `attachments` | Adds a message to the running turn. |
| `interrupt` | `threadId`, `turnId` | Ends the current reply of the agent. |
| `stop` | `threadId`, `turnId` | Ends the turn as stopped. |
| `settings` | `threadId`, `choice` | Changes the choice of the running turn. |
| `notice` | `threadId`, `turnId`, `notices` | Gives app notes to the running turn. |
| `attachment.put` | See [Attachments](files-and-stats.md#attachments) | Writes one part of an attached file. |
| `files.read`, `files.diff` | See [Reads and diffs](files-and-stats.md#reads-and-diffs) | Reads a file or a diff. |
| `report.refresh` | `kind`, and `rootId` for a file report | Sends one full report again. |
| `stats.read` | None | Sends `stats.updated`. |
| `secret.grant`, `secret.deny` | See [The request](secrets.md#the-request) | Answers a secret request. |
| `tool.result` | See [Backend tools](secrets.md#backend-tools) | Answers a backend tool call. |
| `update.check` | None | Checks the feed now, as [Checks](updates.md#checks) says. |
| `skill.read` | See [Skills](files-and-stats.md#skills) | Reads one skill. Capability `skills`. |

- `choice` holds `agent`, `model`, `effort`, and `fast`. `agent` is
  `claude` or `codex`. `model` is a model name of the agent. `effort` is
  `none`, `low`, `medium`, `high`, `xhigh`, `max`, or `ultra`. `fast` is a
  boolean that asks for fast mode.
- `message` holds `id` and `text`. The agent gets the text, then the
  lines of its attachments.
- `credential` is [the turn credential](credential-sidecar.md#the-turn-credential):
  the gateway URL and the turn token of the agent. No command carries a
  real login.
- `attachments` holds the IDs of complete attached files.
- `report.refresh` takes the kinds `tree`, `changes`, `ports`, and
  `skills`.
- Commands of one thread take effect in the order of arrival. Commands of
  different threads do not wait for each other. `stop` waits for no
  earlier command.
- A command that the runner cannot read, or whose type it does not know,
  changes nothing. The runner sends `runner.warning` with the code
  `invalid_command`. A `turn` with a readable `threadId` and `turnId` gets
  `turn.failed` with that code instead.

## Events

| Event | Fields | Meaning |
| --- | --- | --- |
| `turn.started` | `threadId`, `turnId`, `choice`, `messageIds`, `startedAt` | The agent process of the turn started. |
| `turn.thinking` | `threadId`, `turnId` | The agent thinks. |
| `assistant.delta` | `threadId`, `turnId`, `messageId`, `text` | New text of a reply. |
| `assistant.completed` | `threadId`, `turnId`, `messageId`, `text`, `userMessageIds` | The whole text of a reply, and the messages that it answers. |
| `tool.updated` | `threadId`, `turnId`, `tool` | A tool call started or changed. |
| `tool.detail.part` | `threadId`, `turnId`, `toolId`, `partNumber`, `final`, `detail`, and `tool` on part 1 | One part of a long tool detail. |
| `turn.completed` | `threadId`, `turnId`, `state`, `durationMs`, `files`, `omittedFileCount`, `userMessageIds`, optional `filesUnavailable` and `endReason` | The turn ended. |
| `turn.failed` | `threadId`, `turnId`, `error`, `durationMs`, `userMessageIds` | The turn failed. |
| `thread.started` | `threadId`, `parentThreadId`, `parentTurnId`, `agent`, optional `description` | A subagent thread started. |
| `notice.read` | `threadId`, `turnId`, `noticeIds` | The agent read app notes. |
| `files.snapshot`, `files.changed`, `files.unavailable` | See [File reports](files-and-stats.md#file-reports) | File reports. |
| `stats.updated` | See [Stats](files-and-stats.md#stats) | CPU, memory, and disk. |
| `secret.request`, `tool.call` | See [Secrets](secrets.md) | Requests of the runner server. |
| `ports.updated`, `skills.updated` | See [Listening ports](files-and-stats.md#listening-ports) and [Skills](files-and-stats.md#skills) | Capabilities `ports` and `skills`. |
| `runner.ready` | None | The first reports of the connection went out. |
| `runner.warning` | `code`, `message`, optional `threadId`, `turnId`, `commandId` | A problem that ends no turn. |

- `tool` holds `id`, `name`, `kind`, `target`, `detail`, and `state`.
  `name` is the tool name of the agent. `kind` is `read`, `search`,
  `create`, `edit`, `run`, `computer`, or `other`. `detail` is a string or
  null. `state` is `running`, `done`, `stopped`, or `failed`.
- `state` of `turn.completed` is `finished` or `stopped`. Its `endReason`
  is absent, or `background_work_limit`.
- `files` of `turn.completed` lists the files that the turn changed, as
  [Changed files of a turn](files-and-stats.md#changed-files-of-a-turn)
  says.
- `error` of `turn.failed` holds a stable `code` and a `message`.
- No event holds a message in the format of an agent program. Reason: the
  backend then needs no knowledge of the agents.

## Turns

- Each turn that the runner accepts gets exactly one end:
  `turn.completed` or `turn.failed`. This holds also when Stop, a
  shutdown, or a crash comes before the agent starts.
- The runner saves a record of each accepted turn before the turn starts.
  It keeps the record across a crash and a restart, until the backend
  confirms the end of the turn.
- A resent `turn` or `stop` that finds the record of its turn starts
  nothing and sends no second end.
- `stop` closes the agent process of its turn, drops each waiting message
  of the turn, and sends one end with the state `stopped`.
- A `stop` of a pending turn sends that end at once, with no
  `turn.started`. A `stop` of an unknown turn also sends one stopped end,
  and the runner keeps a record of that turn.
- Reason: work that Stop or a shutdown ended must not run later.
- At a shutdown, the runner sends a stopped end for each accepted turn
  that has no end. After a restart, it does the same for each turn that
  it accepted before. It starts no agent for such a turn.
- A turn that cannot start ends with `turn.failed` and its cause, such as
  a failed save of its record.
- A `turn` for a thread with a running turn fails with `thread_busy`. A
  `turn` whose agent is not the agent of its thread fails with
  `agent_mismatch`.
- A `turn` for an agent or a login kind that the `hello` did not offer
  fails with `agent_unavailable`.
- The runner sends the end of a turn only after each agent process of the
  turn has exited.

## Steering

- A `message` joins the running turn that it names. The agent gets it at
  its next step, also during a reply.
- A `message` for a turn that is not running changes nothing. The runner
  sends `runner.warning` with the code `turn_not_running`.
- One reply can answer several messages. Its `assistant.completed` names
  each of them in `userMessageIds`.
- `interrupt` ends the current reply of the agent at once. Each waiting
  message of the turn then goes to the agent, in order. When no message
  waits, the turn ends with the state `stopped`.
- `settings` changes the choice of the running turn of its thread. Its
  agent must be the agent of the thread. A change that the agent cannot
  take at once applies from its next reply in the same turn.
- A thread with no running turn ignores `settings`, because each `turn`
  carries its own choice.

### Notes

- An app note is a line of text from the backend for the agent, with an
  `id`. It is not a message of a person.
- `notice` gives notes to the running turn that it names. It never starts
  a turn. A `notice` for a turn that is not running changes nothing.
- The `notices` of a `turn` reach the agent in the prompt of its message,
  after the message.
- The agent gets the notes of a thread in the order of the backend.
- The runner sends `notice.read` with the ID of each note that the agent
  took in, before the end of its turn. A note gets at most one
  `notice.read`.
- A note with no `notice.read` at the end of its turn is not read. The
  backend can send it again with a later turn.

## Agents

### Agent programs and processes

- The settings `agents.claude.path` and `agents.codex.path` give the
  agent programs. The runner program does not bundle them. A release can
  carry them as parts, as [Releases](updates.md#releases) says.
- Each release names the version range of each agent program that it
  supports. The `hello` offers only an agent whose program exists and is
  in range.
- Both agents run with no approval prompts and with the rights of the
  runner user.
- Each turn starts its own agent process, and the end of the turn closes
  it. So no agent process keeps a turn token after its turn.
- To close an agent process, the runner sends a stop signal. A process
  that still runs 5 seconds later is killed.
- An agent process that fails or exits early fails its turn with
  `agent_failed`, unless Stop or a shutdown ended it.

### The agent environment

- An agent process gets the environment of the runner, without each
  variable whose name starts with `ANTHROPIC_`, `CLAUDE_`, `OPENAI_`,
  `CODEX_`, or `AGENT_RUNNER_`.
- The runner adds the agent homes, the commit author, and the socket of
  [the runner server](secrets.md#the-runner-server).
- `agents.env_file` names an optional env file, with no default. Each
  agent process then gets the variables that the file sets.
- No agent environment holds a turn token, a gateway URL, the runner
  token, or a secret value.

### Instructions, MCP servers, and the commit author

- The `instructions` of the first `turn` of a thread are its agent
  instructions. The runner saves them with the thread. Each later agent
  process of the thread gets the saved text exactly, also after a restart.
- The agent gets the instructions in addition to the default instructions
  of its program.
- `mcpServers` gives the MCP servers of the turn by name. A stdio server
  has `command`, `args`, and `env`. An HTTP server has `url` and
  `headers`.
- Each agent process also gets the runner server, named `agent-runner`.
  The runner ignores a `mcpServers` entry of that name, with a warning.
- `agents.mcp_file` names a JSON file with an `mcpServers` object, such as
  `~/.claude.json`. Each agent process also gets the entries that
  `agents.mcp_entries` names. The runner reads the file at each agent
  start. A missing or invalid entry gives a warning, and the agent starts
  without it.
- `commitAuthor` holds `name` and `email`. Each agent process of the turn
  gets them as the Git author and committer, also after a message during
  the turn.
- Without a commit author, Git uses its own settings. A malformed author
  gives a warning, and the turn goes on with the Git settings.

### Conversations

- A thread keeps its agent conversation across its turns and across
  restarts of the runner.
- A saved conversation that the agent cannot resume fails the turn with
  `resume_failed`.
- A Codex thread keeps its conversation when its login kind changes
  between turns. When the saved conversation belongs to another model
  provider, the runner forks it on the current provider. Later turns then
  resume the fork. Reason: Codex refuses a resume across providers.
- A refused fork fails the turn with `resume_failed`.

### Background work of Claude

- Live work is each background task of the agent program that runs or
  waits to start, and each wake-up.
- A Claude turn stays open after a reply while live work remains. Such a
  time is a wait. A waiting turn is a running turn for each rule of this
  doc.
- When a task ends or a wake-up fires, the agent works again in the same
  turn. The turn ends with the state `finished` when the agent is idle and
  no live work remains.
- At the end of a reply, the agent gets one note that names each task and
  wake-up that no earlier note of the turn named. The note says that the
  turn stays open while the work runs. It asks the agent to stop the work
  that it does not need, then to end its reply. No event shows the note.
- A turn waits at most 30 days, counted from its first wait. A message
  that joins the turn during a wait starts the count again.
- At the limit, the runner closes the agent process at the end of the
  current reply. It sends `turn.completed` with the state `finished` and
  the `endReason` `background_work_limit`.
- A Codex turn does not wait. Reason: Codex does not tell its agent when
  background work ends.

### Dropped answers of Claude

- A drop is a model answer that ends before it is complete.
- After a drop, the runner sends the agent one continue message in place
  of a failure. The turn keeps running.
- The continue message asks the agent to continue from where it stopped,
  and to say in one short sentence that the connection dropped. No event
  shows the continue message.
- Each agent process gets at most one continue message. A second drop
  fails the turn with `answer_dropped`.
- Codex gets no continue message, because it reconnects a dropped answer
  by itself.

## Limits

- An event envelope holds at most 1 MiB, or 1,048,576 bytes, of compact
  UTF-8 JSON. A command holds at most the same.
- The runner checks the envelope limit before the outbox gives an event a
  number. An event that does not fit gets no number. The runner sends
  `runner.warning` with the code `event_too_large`, and later events
  continue.
- Each tool detail goes whole. A `tool.updated` that would pass the
  envelope limit goes as `tool.detail.part` events instead.
- Part 1 carries the `tool` with a null `detail`. Each part fits the
  envelope limit. The last part has `final: true`.
- The parts of one detail take their numbers together, in one save. When
  one part does not fit, no part gets a number.
- A part never splits a Unicode code point. A lone UTF-16 surrogate
  becomes U+FFFD before the split.
- The receiver joins the parts in number order. It gives the backend one
  `tool.updated` after the last part. No part reaches the backend alone.
- [Report limits](files-and-stats.md#report-limits) gives the limits of
  file events and of the changed files of a turn.
