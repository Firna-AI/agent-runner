# Runner protocol

This doc holds the requirements and the decisions in force for the
connection between a runner and its backend. It covers the wire format,
the handshake, the outbox, the refusals, the threads, the commands, the
events, and the limits. The terms are those of the
[architecture doc](architecture.md#terms). The other docs give the
messages of their areas, as the tables of
[Commands](#commands) and [Events](#events) link.

## Wire format

- Each message is one compact UTF-8 JSON object. A `type` field names it.
- Field names use camelCase. A type is lowercase words joined by dots,
  such as `turn.completed`.
- Integers are JSON numbers from -(2^53 - 1) to 2^53 - 1. Counts and
  decimal measures are never negative.
- The integer range also applies to opaque extension and backend tool
  fields. These fields allow floating-point values. Use decimal strings
  for exact integers outside the safe range.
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
- The receiver refuses a WebSocket upgrade request with more than one
  `Authorization` header.
- With stdio, a host program starts the runner. Commands come on standard
  input. Events and replies go to standard output. Logs go to standard
  error. With a Unix socket, the runner connects to `connection.socket`.
- On stdio and on a Unix socket, each line holds one message. These
  transports carry no runner token, because the host program owns the
  pipe or the socket file.
- Each transport takes messages of up to 8 MiB, or 8,388,608 bytes.
- After a failed or dropped connection, the runner connects again. The
  first delay is 1 second. Each later delay doubles, up to 30 seconds. A
  `welcome` resets the delay.
- The end of standard input ends a stdio runner, as a shutdown does.
- When a stdio runner saves a new stream after rotation, it closes its
  pipes and exits with code `75`. The host must launch it again with the
  same state file and fresh pipes. The new process sends the new stream ID
  in its `hello`.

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
| `agents` | array | Each usable agent, with `agent`, the program `version`, its `loginKinds`, and an optional [`machineLogin`](machine-login.md#the-status-in-hello). `loginKinds` is empty for an agent that only machine turns can use, as [Claude versions](machine-login.md#claude-versions) says. |
| `roots` | array | The ID of each root. The repository comes first. |
| `capabilities` | array | The capabilities that the runner offers. |
| `extensions` | array | The extension names that the runner offers. |
| `commandBudget` | integer | Optional. The initial number of ordinary command slots on this connection. |
| `noticeBudget` | integer | Optional. The number of note commands the runner has room for when this connection opens. |
| `stopCancel` | `true` | Optional. The runner supports priority cancellation and budgeted Stops that can create records. |

| `welcome` field | Type | Meaning |
| --- | --- | --- |
| `protocolVersion` | integer | The version of this connection, equal to the version of `hello`. |
| `acceptedProtocolVersions` | array | Each protocol version that the backend accepts. |
| `streamId` | string | The stream of `hello`. |
| `confirmedThrough` | integer | The highest event number of the stream that the backend stored, or 0. |
| `capabilities` | array | The offered capabilities that the backend accepts. |
| `extensions` | array | The offered extensions that the backend accepts. |
| `tools` | array | The [backend tools](secrets.md#backend-tools). |
| `commandBudget` | integer | Optional. Echoes the offered budget to activate it on this connection. |
| `noticeBudget` | integer | Optional. Echoes the offered note budget to activate it on this connection. |
| `stopCancel` | `true` | Optional. Echoes the offered Stop admission rules to activate them on this connection. |

```json
{"type":"hello","protocolVersion":1,"runnerId":"runner-7f3a",
 "streamId":"0b9c2e4a","processStartId":"6f1d8a20",
 "release":{"version":"1.4.0","target":"x86_64-unknown-linux-musl","features":["boat"]},
 "agents":[{"agent":"claude","version":"2.1.318","loginKinds":["token","api-key"]}],
 "roots":["repo","notes"],"capabilities":["attachments","skills","update"],
 "extensions":[],"commandBudget":32,"noticeBudget":32,"stopCancel":true}
```

```json
{"type":"welcome","protocolVersion":1,"acceptedProtocolVersions":[1],
 "streamId":"0b9c2e4a","confirmedThrough":41,
 "capabilities":["attachments","skills"],"extensions":[],"tools":[],"commandBudget":32,"noticeBudget":32,"stopCancel":true}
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
  version. A new optional field or a new capability needs none. So a
  capability name that a reader does not know leaves its message valid.
- The receiver accepts each version that it supports, and closes the
  connection on any other.

## Capabilities

| Capability | Gate | Adds |
| --- | --- | --- |
| `attachments` | `files.attachments_dir` set, or `files.context_folder` on | `attachment.put` |
| `contextFolder` | `files.context_folder` | Context folder entries in the tree report |
| `machineLogin` | `agents.machine_login` | [`login.check`](machine-login.md#the-login-check) |
| `ports` | `ports.enabled`, on Linux | `ports.updated` |
| `skills` | `skills.enabled` | `skills.updated`, `skill.read`, and the Codex skill input |
| `update` | `update.enabled`, on Linux | `update.check` |

- The runner offers a capability only when its gate is on.
- The runner sends the events of a capability only when the `welcome`
  accepts it.
- The backend sends the commands of a capability only when the `welcome`
  accepts it.
- A `report.refresh` for declined `ports` or `skills` gets a
  `runner.warning` with code `command_unavailable` and its `commandId`.

### Extensions

- An extension is a set of commands and events of an adopter
  (Decision 1). Its message type is `ext.`, the extension name, a dot,
  and its own name, such as `ext.acme.title.updated`. Each part between
  dots holds one or more lowercase ASCII letters and digits.
- An extension event holds `type` and top-level fields that its
  extension defines. An extension command also holds `commandId`.
- An extension is active when the `hello` offers it and the `welcome`
  accepts it. Neither side sends a message of an extension that is not
  active.
- Extension events use the outbox, its numbers, and its confirms. The
  receiver gives them to the extension handler of the backend, never as
  thread events.
- The runner gives each extension command to its extension handler, in
  the order of arrival.

## The outbox

On startup, the runner waits for the first `welcome` to reconcile its
saved stream before assigning event numbers. If shutdown starts first,
the runner leaves unfinished turns for the next startup to recover.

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
- The backend sends `confirm` with `streamId` and `throughEventNumber`.
  The number is the highest it stored with no gap.
- The runner keeps the highest confirmation for the connection. It
  removes confirmed events up to the greater of `confirmedThrough` in
  `welcome` and the highest event whose send completed on the connection.
  As later sends complete, it applies the rest of the confirmation.
- A confirmation for a different stream or above the last saved event
  number closes the connection.
- After a `welcome` in the saved stream's replay range, the runner removes
  each event through `confirmedThrough`. It sends each later event in order, with
  its first number and payload. If the `welcome` declines an event's
  capability or extension, the runner saves `runner.warning` with code
  `event_withheld` at that event's number and sends the warning in its place.
- A dropped connection loses no event. A resent event shows once: the
  receiver confirms an event at or below its cursor again, and does not
  give it to the backend again.
- An event number above the cursor plus 1 is a gap. The receiver then
  closes the connection with no confirm. A storage failure of the backend
  does the same. The event stays in the outbox.
- A new state file starts a new stream with a new ID. So does a `welcome`
  whose `confirmedThrough` is above the last event number of the stream.
  Reason: a restored copy of an old state file must not reuse numbers
  that the backend stored.
- A `welcome` below the runner's saved confirmation also starts a new
  stream. The runner carries its unconfirmed events into the new stream in
  order with their original payloads and occurrence times. It uses saved
  child context to announce subagent threads and turns before their carried
  events. Events through the saved confirmation are outside the replay range.
- The backend stores carried events under the new stream ID and numbers.
  Backend turn identities and stored ends still apply across streams of
  the same runner. Subagent turn identities use their announcements in the
  new stream. The usual [refusal rules](refusals.md#refusals) apply.
- After either rotation, the runner saves the new stream and closes the
  connection. A runner that dials its backend connects again with a fresh
  `hello`. A [stdio runner](#transports) exits for the host to restart it.
- File results, skill reads, and login check results are replies outside
  the outbox. A reply goes only on the connection of its request. A lost
  reply is not sent again.

## Refusals

The receiver refuses an event for good when it is too large, invalid,
or of a turn that the backend does not know.
[Refusals and repairs](refusals.md) gives the markers, the confirms, and
the report repairs.

## Threads

Each command and event of a thread names it in `threadId`.
[Threads](turns-and-agents.md#threads) gives the rules of the threads
and of the subagent threads.

## Commands

Each command has `type` and `commandId`. The backend can send a command
again after a reconnect, with the same `commandId`. A repeated
`commandId` changes nothing in one runner process. After a restart, the
turn records keep a resent `turn` or `stop` from acting twice until the end
is confirmed. The backend owns retries after it stores the end, as
[Turns](turns-and-agents.md#turns) describes.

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
| `report.refresh` | `kind`: `tree` or `changes` with a `rootId`, or `ports` or `skills` | Sends one full report again. |
| `stats.read` | None | Sends `stats.updated`. |
| `secret.grant`, `secret.deny` | See [The request](secrets.md#the-request) | Answers a secret request. |
| `tool.result` | See [Backend tools](secrets.md#backend-tools) | Answers a backend tool call. |
| `update.check` | None | Checks the feed now, as [Checks](updates.md#checks) says. |
| `skill.read` | See [Skills](optional-reports.md#skills) | Reads one skill. Capability `skills`. |
| `login.check` | See [The login check](machine-login.md#the-login-check) | Checks the machine login again. Capability `machineLogin`. |

- [Turns and agents](turns-and-agents.md) gives the fields and the effect
  of `turn`, `message`, `interrupt`, `stop`, `settings`, and `notice`.
- `credential` is [the turn credential](credential-sidecar.md#the-turn-credential):
  the gateway URL and the turn token of the agent, or only the `machine`
  login kind of a [machine turn](machine-login.md#the-machine-turn). No
  command carries a real login.
- Commands of one thread take effect in the order of arrival. Commands of
  different threads do not wait for each other. A Stop that signals a
  pending or running turn waits for no earlier command.
- A command that the runner cannot read, or whose type it does not know,
  changes nothing. The runner sends `runner.warning` with the code
  `invalid_command`. A `turn` with usable `threadId` and `turnId` gets
  `turn.failed` with that code instead. If the message ID is unusable,
  the failed end omits it.

### Command budget

- The runner has 32 ordinary slots and 32 note slots across connections.
  It offers available slots as `commandBudget` and `noticeBudget` in
  `hello`. The backend echoes each accepted value in `welcome`. Either
  offer can be zero.
- Each `notice` spends one note slot, including a repeated `notice`.
  `turn` spends an ordinary slot even when it carries notes. Each other
  ordinary command also spends one ordinary slot, including a repeated
  command or a report repair. The backend waits when the allowance for its
  command is zero. Waiting for a note slot does not delay ordinary sends.
- With `stopCancel` accepted, `stop` spends an ordinary slot when the
  ordinary allowance is active. It may create a record. `confirm` and
  `stop.cancel` use no slot.
- `tool.result`, `secret.grant`, and `secret.deny` also use no slot.
  The runner handles each reply directly. Its own open requests bound
  the replies it can accept.
- The backend discards a repair still waiting to send when a complete
  report ends it. See [Repairs](refusals.md#repairs).
- The runner renews slots as commands leave their last runner queue.
  A command waiting for a report worker or agent input still uses its
  slot. A held `notice` keeps its slot until the notes are consumed or the
  turn ends. A connection-local `command.budget` gives counts in `commands`
  and, when echoed, `notices`. Each count adds slots to its own allowance.
  Counts are nonnegative and at least one is positive.
- Grants have no event number and need no confirmation. The next
  connection starts with its own offer. Commands that still wait in
  the runner reduce that offer.
- Grants renew only the allowances echoed in `welcome`. The initial
  ordinary offer accounts for notes already held by the runner. This
  provides room for peers that echo only `commandBudget` and spend it on
  both kinds of command. When `welcome` activates the separate note
  allowance, the runner grants the remaining ordinary slots.
- The runner keeps held notes in their own queue across connections.
  It enforces both queue limits even when neither offer was echoed.
  The runner closes the connection when the backend exceeds an allowance
  or sends another command to a full queue for its class.
  Repeats still spend advertised credit, and the runner discards repeats
  that spend no credit before applying the hard queue limit.

### Stop admission

- With `stopCancel` accepted, the backend can send `stop.cancel` for a
  turn whose end it has yet to store. The message carries `commandId`,
  `threadId`, `turnId`, and a positive `request` number unique on that
  connection. The backend can have up to 32 requests awaiting results.
- The runner signals the turn directly if it received its `turn` command
  and the turn is still pending or running. Repeat requests for these
  turns also signal directly. A `stop.cancel` never queues work or creates
  a turn record.
- The runner sends `stop.cancel.result` with the same `request`. It sets
  `known` to `true` if it signalled the turn or already handled that
  `commandId`. Otherwise it sets `known` to `false` and the command ID
  remains available for a retry. The result has no event number and goes
  only on that connection.
- Registration on the backend before a connection dropped does not prove
  that the runner received the turn. The backend uses the same cancellation
  request on a new connection for a registered turn with no stored end.
- A backend with no registration for the target, or with a `known: false`
  result, waits for an ordinary slot before sending `stop`. If the backend
  sends the target's `turn` while the Stop is waiting, it checks again
  whether it can signal the turn directly. It checks for a stored end
  before sending `stop`. A `stop` that finds a pending or running turn
  still signals it directly. A `stop` that finds an ended record sends
  no second end.
- Without `stopCancel`, `stop` still signals a pending or running turn
  directly. A `stop` that must queue work uses the runner's hard ordinary
  queue limit even though the backend spends no advertised slot for it.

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
| `ports.updated`, `skills.updated` | See [Listening ports](optional-reports.md#listening-ports) and [Skills](optional-reports.md#skills) | Capabilities `ports` and `skills`. |
| `runner.ready` | None | The first reports of the connection went out. |
| `runner.warning` | `code`, `message`, optional `threadId`, `turnId`, `commandId` | A problem that ends no turn. |

- `tool` holds `id`, `name`, `kind`, `target`, `detail`,
  `omittedDetailBytes`, and `state`. `name` is the tool name of the agent.
  `kind` is `read`, `search`, `create`, `edit`, `run`, `computer`, or
  `other`. `target` is a string that names what the tool acts on, such as
  a path. `detail` is a string or null, as [Limits](#limits) says.
  `state` is `running`, `done`, `stopped`, or `failed`.
- [Turns](turns-and-agents.md#turns) gives the fields of `turn.completed`
  and `turn.failed`.
- No event holds a message in the format of an agent program. Reason: the
  backend then needs no knowledge of the agents.

### Warning and failure codes

The runner sends these codes in `runner.warning`.

| Code | Meaning |
| --- | --- |
| `command_unavailable` | The runner cannot perform the requested operation on this connection. |
| `event_withheld` | The backend declined the capability or extension of a queued event. |
| `service_failed` | A runner service could not complete a request or a report. |
| `read_only_thread` | The command targets a read-only subagent thread. |
| `attachment_transfer_failed` | The runner could not store the attachment part. |
| `invalid_commit_author` | The supplied Git commit author is invalid. Git uses its own settings. |
| `reserved_mcp_server` | A turn supplied an MCP server named `agent-runner`. The runner keeps its own server under that name. |
| `context_unavailable` | The runner could not set up the context folder. |
| `org_skills_unavailable` | The runner could not copy the organization skill repository. |

If the runner cannot save the start of a turn, it sends `turn.failed` with
`error.code` set to `state_save_failed`.

## Limits

- An event envelope holds at most 1 MiB, or 1,048,576 bytes, of compact
  UTF-8 JSON. A command holds at most the same.
- A reader checks the limits of messages, commands, envelopes, and file
  events against the received bytes, with white space and unknown fields.
- The runner checks the envelope limit before the outbox gives an event a
  number. An event that does not fit gets no number. The runner sends
  `runner.warning` with the code `event_too_large`, and later events
  continue.
- A tool detail holds at most 4 MiB, or 4,194,304 bytes, of UTF-8 before
  JSON escaping. Over the cap, the runner keeps the longest prefix that
  does not split a code point.
- `omittedDetailBytes` gives the UTF-8 bytes of the cut part, before JSON
  escaping. It is 0 for a null or a complete detail. It counts only the
  detail of its own tool update. `tool.updated` carries it in its `tool`,
  and so does part 1 of `tool.detail.part`.
- The runner cuts a detail only after the output filter. Reason: a cut
  before the filter can leave the start of a masked value, which the
  filter then cannot match.
- The runner replaces each lone UTF-16 surrogate escape with U+FFFD
  before decoding agent output, requests to the runner server, and frames
  from the backend.
- A `tool.updated` that would pass the envelope limit goes as
  `tool.detail.part` events. Part 1 carries the `tool`, with a null
  `detail` and an `id` equal to `toolId`. Each part fits the envelope
  limit and never splits a code point. The last part has `final: true`.
- The parts of one detail take their numbers together, in one save. When
  one part does not fit, no part gets a number.
- The receiver joins the parts in number order. It gives the backend one
  `tool.updated` after the last part. No part reaches the backend alone.
- [Report limits](files-and-stats.md#report-limits) gives the limits of
  file events and of the changed files of a turn.
