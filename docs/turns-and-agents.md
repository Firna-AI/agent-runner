# Turns and agents

This doc holds the requirements and the decisions in force for the
threads, the turns, and the agents of a runner. It covers the threads, the
turn command, the turns, steering, app notes, and the agents. The terms
are those of the [architecture doc](architecture.md#terms). The
[runner protocol](protocol.md) gives the envelope, the tables of the
commands and the events, and the limits.

## Threads

- A thread is one conversation of one agent. The backend makes each
  thread ID and each turn ID. Reason: the backend owns the order of user
  input.
- The agent of a thread never changes. A thread runs at most one turn at a
  time.
- Each subagent of a running agent gets a thread of its own (Decision 6).
  The runner makes its ID, unique in the stream. It sends
  `thread.started` with `parentThreadId` and `parentTurnId` first.
- A subagent thread is read-only. The backend sends it no command. The
  runner ignores such a command and sends `runner.warning` while it keeps
  the thread record. The backend protects the thread after its end is confirmed.
- Each subagent run is one turn of its thread, with a turn ID that the
  runner makes. It gets exactly one end. The end of a parent turn first
  ends each open turn of its subagent threads.

## The turn command

The `turn` command holds `threadId`, `turnId`, `choice`, `message`, and
`credential`. It can also hold `attachments`, `instructions`,
`commitAuthor`, `mcpServers`, and `notices`. The `message` command holds
`threadId`, `turnId`, `message`, and optional `attachments`.

- `choice` holds `agent`, `model`, `effort`, and `fast`. `agent` is
  `claude` or `codex`. `model` is a model name of the agent. `effort` is
  `none`, `low`, `medium`, `high`, `xhigh`, `max`, or `ultra`. `fast` is a
  boolean that asks for fast mode.
- The `message` field holds `id` and `text`. The agent gets the text, then
  the lines of its attachments.
- `credential` is [the turn credential](credential-sidecar.md#the-turn-credential).
- `attachments` holds the IDs of complete attached files, as
  [Attachments](files-and-stats.md#attachments) says.
- [Agents](#agents) gives `instructions`, `commitAuthor`, and
  `mcpServers`. [Notes](#notes) gives `notices`.

## Turns

- Each turn that the runner accepts gets exactly one end:
  `turn.completed` or `turn.failed`. This holds also when Stop, a
  shutdown, or a crash comes before the agent starts.
- The `state` of `turn.completed` is `finished` or `stopped`. Its
  `endReason` is absent, or `background_work_limit`.
- The `files` of `turn.completed` list the files that the turn changed,
  as [Changed files of a turn](files-and-stats.md#changed-files-of-a-turn)
  says.
- The `error` of `turn.failed` holds a stable `code` and a `message`.
- The runner saves a record of each accepted turn before the turn starts.
  It keeps the record across a crash and a restart, until the backend
  confirms the end of the turn.
- A resent `turn` or `stop` that finds the record of its turn starts
  nothing and sends no second end. This also applies to commands the runner
  received before the confirmation and is still processing.
- The backend keeps the first stored end of each turn. As soon as it
  stores that end, it refuses new `turn` and `stop` sends for that identity.
  It sends any already-admitted `turn` or `stop` before confirming the end.
- After recovery from a lower cursor, the backend uses a fresh turn ID for
  new work. It retries an earlier turn ID only if its records establish
  that the turn has no stored end.
- `stop` closes the agent process of its turn, drops each waiting message
  of the turn, and sends one end with the state `stopped`.
- Stop signals a pending turn before it starts. The runner delivers its
  stopped end without `turn.started`. A Stop that creates a record also
  gets one stopped end. See [Stop admission](protocol.md#stop-admission).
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
  fails with `agent_unavailable`. A machine turn follows
  [Admission](machine-login.md#admission), and can fail with `no_login`.
- A `turn` of a gateway login kind with an invalid `gatewayUrl` or
  `gitCredentialUrl` fails with `invalid_command` before any agent
  receives the token. See
  [The turn credential](credential-sidecar.md#the-turn-credential).
- The runner sends the end of a turn only after each agent process of the
  turn has exited.

## Steering

- A `message` joins the running turn that it names. The agent gets it at
  its next step, also during a reply.
- A `message` for a turn that is not running changes nothing. The runner
  sends `runner.warning` with the code `turn_not_running` and the message
  command's `commandId`. If the turn is closing, the runner saves the end
  before sending the warning. The warning omits `turnId`.
- One reply can answer several messages. Its `assistant.completed` names
  each of them in `userMessageIds`.
- `interrupt` ends the current reply of the agent at once. Each waiting
  message of the turn then goes to the agent, in order. When no message
  waits, the turn ends with the state `stopped`.
- Reason: a steered turn holds several replies, and a user may want to
  cut only one.
- `settings` changes the choice of the running turn of its thread. Its
  agent must be the agent of the thread. A change that the agent cannot
  take at once applies from its next reply in the same turn.
- A thread with no running turn ignores `settings`, because each `turn`
  carries its own choice.

### Notes

- An app note holds an `id` and a `text`, a line of text from the backend
  for the agent. It is not a message of a person.
- `notice` gives notes to the running turn that it names. It never starts
  a turn. A `notice` for a turn that is not running changes nothing.
- App notes never start a reply or keep a turn open on their own. The
  driver holds notes that arrive between replies and sends them with
  the next user message. If the turn ends first, those notes stay unread.
- A held `notice` uses the note allowance until its notes are consumed or
  the turn ends. A user message can still use an ordinary slot.
  See [Command budget](protocol.md#command-budget).
- The `notices` of a `turn` reach the agent in the prompt of its message,
  after the message.
- The agent gets the notes of a thread in the order of the backend.
- The runner sends `notice.read` with the ID of each note that the agent
  took in, before the end of its turn. It suppresses retries through the
  confirmation of `notice.read`, including commands received before that
  confirmation. The backend removes a note from its retry set as soon as
  it stores `notice.read`. It sends any already-admitted command carrying
  that note before it confirms `notice.read`.
- A note with no `notice.read` at the end of its turn is not read. The
  backend can send it again with a later turn.

## Agents

### Agent programs and processes

- The settings `agents.claude.path` and `agents.codex.path` give the
  agent programs. The runner program does not bundle them. A release can
  carry them as parts, as [Releases](updates.md#releases) says.
- Each release names the version range of each agent program that it
  supports. The `hello` offers an agent whose program exists and is in
  range. The machine login of Claude also accepts later versions, for
  machine turns only, as [Claude versions](machine-login.md#claude-versions)
  says. A turn of a gateway login kind still needs a version in range.
- Both agents run with no approval prompts and with the rights of the
  runner user.
- Each turn starts its own agent process, and the end of the turn closes
  it. So no agent process keeps a turn token after its turn.
- Each agent process runs in its own process group. The runner signals
  only that group. To close an agent process, the runner sends `SIGTERM`.
  After 5 seconds, or earlier when each process of the group has exited,
  it sends `SIGKILL`, so that no process of the group stays as an orphan.
  When no close runs, for example when the host program shuts down its
  async runtime, the runner sends `SIGKILL` to the group at once.
- The runner reaps an agent process only after the last signal to its
  group. Reason: the reap frees the group number for a new group. A check
  of the group just before each signal leaves this race open.
- A host program that embeds the runner keeps each child of the runner
  waitable. It does not ignore `SIGCHLD` or set `SA_NOCLDWAIT`. It waits
  only for its own children, and only by process ID. The rule covers every
  child of the runner, not only the agent processes. Reason: without the
  rule, the host or the kernel can reap an agent process before the last
  signal to its group. That reap frees the group number.
- When the runner finds such a reap, it logs a warning. It then sends no
  further signal to the group of that process. So a process of that group
  can stay as an orphan. Rejected alternative: a further signal to the
  group while a check finds a live process in it. Reason: the group can
  empty, and a new group can take its number, between the check and the
  signal.
- The runner removes the private files of an agent process, such as its
  turn token, only after the process has exited.
- A host program can force the stop of all agent processes through a
  handle that it gives to the runner. A force stop sends `SIGKILL` at once
  to the group of each agent process that runs. It returns after each of
  these processes has exited and the runner has tried to remove its
  private files. A removal that fails gives a warning in the log of the
  runner.
- After a force stop, the handle refuses each agent start. The turn of a
  refused start fails with `agent_failed`, unless Stop or a shutdown ended
  it. A host program that runs a new runner after a force stop gives it a
  new handle. Rejected alternative: a rule that the host shuts down the
  runner before the force stop. Reason: an agent start that is in progress
  can still start its process after the force stop.
- An agent process that fails or exits early fails its turn with
  `agent_failed`, unless Stop or a shutdown ended it.

### The agent environment

- An agent process inherits the runner's filtered environment. The
  runner drops variables with the prefixes `ANTHROPIC_`, `CLAUDE_`,
  `OPENAI_`, `CODEX_`, and `AGENT_RUNNER_`. It also drops `CLAUDECODE`,
  `GH_TOKEN`, `GITHUB_TOKEN`, `GH_ENTERPRISE_TOKEN`,
  `GITHUB_ENTERPRISE_TOKEN`, and inherited Git author and committer
  names and email addresses.
- The runner adds the agent homes, the commit author, and the socket of
  [the runner server](secrets.md#the-runner-server).
- `agents.env_file` names an optional env file, with no default. The
  runner applies the same filter and passes the remaining assignments to
  each agent process.
- A machine turn keeps the variables that this filter drops, except the
  prefix `AGENT_RUNNER_` and `CLAUDECODE`. It gets no agent home, as
  [Environment and login](machine-login.md#environment-and-login) says.
- No agent environment holds a turn token, a gateway URL, the runner
  token, or a secret value.

### Instructions, MCP servers, and the commit author

- The `instructions` of the first `turn` of a thread are its agent
  instructions. The runner saves them with the thread. Each later agent
  process of the thread gets the saved text exactly, also after a restart.
- The agent gets the instructions in addition to the default instructions
  of its program.
- `mcpServers` is an object that maps each name to an MCP server of the
  turn. A stdio server has `command`, `args`, and `env`. An HTTP server
  has `url` and `headers`. `args` is an array of strings. `env` and
  `headers` map names to string values.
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
- A Claude thread that changes between the machine kind and a gateway
  login kind fails its resume with `resume_failed`, as
  [Conversations](machine-login.md#conversations) says.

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
