# Secrets

This doc holds the requirements and the decisions in force for secret
values, the runner server, the backend tools, and the output filter. It
covers the request, the approval, the run, the backend tool calls, and
the filter. The terms are those of the
[architecture doc](architecture.md#terms).

A secret reaches the machine only for one run that the backend approves
(Decision 5). When the host supports the run, the runner executes one
command with the values in its environment and masks them in the output.
The agent can read the command result without receiving the values in
normal use.

## The runner server

- The runner server is a stdio MCP server. The runner adds it to each
  agent process, with the name `agent-runner`.
- For the `agent-runner` binary, the command of the server is
  `agent-runner mcp`. A host program that embeds the runner names the
  program and the arguments of the command. Reason: the host program then
  keeps its own command names.
- The server talks to the runner over a private Unix socket. Only the
  runner user can open the socket.
- Each agent process gets the socket path in `AGENT_RUNNER_SOCKET` and a
  key of its own in `AGENT_RUNNER_KEY`. The key names the agent process,
  its thread, and its turn. It works only while that process runs.
- The server holds no backend token and no turn token. Reason: each
  process of the agent user can read the environment of that user.
- The server serves `run_with_secrets` and each backend tool of the last
  `welcome`.

## Run with secrets

The `run_with_secrets` tool takes these fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `secrets` | array of strings | The names of the secrets. |
| `command` | string | One shell command. |
| `reason` | string | Optional. Why the command needs the secrets. |

- Each name is also the variable name of its value. A name holds only
  ASCII letters, digits, and `_`, and does not start with a digit.
- The server refuses an invalid or repeated name with a tool error,
  before any request.
- The description of the tool tells the agent to read each value from its
  variable. It tells the agent to keep each value out of its output, its
  files, and its answers.

## The request

The runner sends `secret.request` for each call:

| Field | Type | Meaning |
| --- | --- | --- |
| `requestId` | string | A new ID that the runner makes. |
| `threadId` | string | The thread of the call. |
| `turnId` | string | The turn of the call. |
| `names` | array | The names of the call. |
| `command` | string | The command of the call. |
| `reason` | string | The reason of the call, or absent. |
| `expiresAt` | date | When the call stops its wait. |

```json
{"type":"secret.request","requestId":"req-4","threadId":"thr-1",
 "turnId":"turn-3","names":["DEPLOY_TOKEN"],"command":"./deploy.sh",
 "reason":"Deploy the preview.","expiresAt":1795788090000}
```

The backend answers with one of two commands:

- `secret.grant` holds `requestId` and `values`, an object that maps each
  name to its value.
- `secret.deny` holds `requestId` and an optional `message`.

These rules apply to the answer:

- The runner sets `expiresAt` to 90 seconds after it makes the request.
- The call waits for the answer, the expiry, or the end of its turn,
  whichever comes first.
- A `secret.grant` that has no value for a name of the request runs
  nothing. The runner sends `runner.warning` with the code
  `invalid_grant`.
- An answer after the expiry, after the end of the turn, or for an unknown
  request changes nothing.
- A denial returns `denied` with the backend message if supplied.
  Expiry or turn end returns `expired`.

## The run

- The runner runs exactly the `command` text of the request, through
  `/bin/sh -c`, with closed standard input, in the first root.
- The environment of the command is the agent environment, plus each
  value under its name.
- The values go nowhere else. No file, argument, event, log, or state
  file of the runner holds a value.
- The runner gives each approved run its own process scope. Shell exit,
  tool disconnect, turn end, and runner process death end the scope.
- Approved runs require Linux with writable cgroup v2 delegation at
  `/sys/fs/cgroup` and `cgroup.kill` (Linux 5.14 or newer). The cgroup
  retains descendants that reparent or create a new session.
- On macOS and on Linux without the required delegation, an approved run
  returns a tool error before the command starts or any value reaches a
  process.
- The tool result holds `exitCode`, `stdout`, and `stderr`. Each stream
  passes the output filter first. Each keeps its last 64 KiB, or 65,536
  bytes, with the count of omitted bytes.
- The runner keeps each value in memory only for its run, and in the
  output filter until the runner process ends.

## Backend tools

The backend can give the agents tools of its own. A tool call then
reaches the backend over the runner connection, with no backend token in
the agent environment.

- The `tools` of `welcome` list the backend tools. Each tool has `name`,
  `description`, and `inputSchema`, a JSON Schema object.
- A name holds only ASCII letters, digits, `_`, and `-`. The runner
  accepts the connection and keeps valid tools when entries are invalid.
  It drops invalid entries and sends one `runner.warning` with the code
  `invalid_backend_tool` for that `welcome`.
- The runner skips a tool named `run_with_secrets`, with a warning.
- Each agent process lists the tools of the last `welcome` at its start.
- A call of a backend tool sends `tool.call` with `callId`, `threadId`,
  `turnId`, `name`, and `input`, a JSON object with the arguments of the
  call.
- The backend answers with `tool.result`. It holds `callId`, `text`, and
  an optional `isError` boolean.
- The call waits for its result until the end of its turn. A result for
  an unknown or ended call changes nothing.

## The output filter

- The filter masks these values:
  - the runner token
  - each turn token that the runner process got
  - each secret value of a run of the runner process
  - each MCP `env` or `headers` value of at least eight Unicode scalar values
- The filter does not mask the logins of the runner user in a machine
  turn, as [Accepted risks](machine-login.md#accepted-risks) says.
- Before the runner saves or sends an event or a reply, it replaces each
  exact copy of a masked value with `[redacted]`. Its own logs pass the
  same filter.
- For a token, each run of at least 21 consecutive characters of the
  token also becomes `[redacted]`. The filter counts Unicode scalar
  values.
- A value that streamed text splits across events is still masked. The
  filter holds back the end of a text while that end can still grow into
  a masked value. More text or the end of the reply releases it.
- A path or a branch name that a file operation needs keeps its real
  value. When the filter changes such a value, the report also carries a
  masked display copy, as [Paths](files-and-stats.md#paths) says.
- The filter keeps its values in memory until the runner process ends.
- Reason: the filter costs little, and it stops a value that reaches an
  event by mistake.

## Accepted risks

- Linux containment relies on the host to protect the delegated cgroups
  and the runner's cleanup process. A command with the runner's UID
  and access to those resources can interfere with cleanup or deliberately
  migrate out of its cgroup.
- A value is in the environment of its command while the command runs.
  Each process of the agent user can read it then.
- A command can write a value to a file, or print it in a changed form.
  The filter masks exact copies only, so the agent and its model provider
  can read a changed or encoded value.
- Each process of the agent user can use the key of a running agent
  process. It can then ask for runs and call backend tools in the name of
  that turn.
- The backend approves the exact text that runs. That text can still do
  more than its reason says.
- A short approved-run secret also masks each unrelated copy of the same
  text. An MCP value shorter than eight Unicode scalar values can appear
  in output.
