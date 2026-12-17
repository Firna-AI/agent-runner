# Machine login

This doc holds the requirements and the decisions in force for the
machine login of Claude. It covers the setting, the status check, the
status in `hello`, the login check, the machine turn, the versions, and
the accepted risks. [Turns and agents](turns-and-agents.md) gives the
rules of every turn. [Credential sidecar](credential-sidecar.md) gives the
gateway login kinds. The terms are those of the
[architecture doc](architecture.md#terms).

The machine login is the own login of the `claude` program on the runner
machine: a sign-in that `claude` saved, or a key or a token in the
environment of the runner. A machine turn uses it with no sidecar, no
gateway, and no turn token. Reason: on the device of the runner user,
Claude then acts as it does in the terminal of that user.

## The setting

- The setting `agents.machine_login` turns on the machine login of
  Claude. It is off by default. Codex has no machine login.
- With the setting on, the runner offers the `machineLogin` capability.
  The capability gates only `login.check`. Rejected alternative: the
  runner refuses a machine turn when the `welcome` does not accept the
  capability. Reason: the `machineLogin` field of the offer already tells
  the backend that machine turns work, and the refusal would add a new
  rejection.
- With the setting off, the runner runs no status check and offers no
  machine login.

## The status check

- With the setting on, and when the `hello` offers Claude, the runner
  asks the Claude program for its login status with
  `claude auth status --json`.
- The runner runs the check at start, before its first `hello`. It runs
  the check again for each `login.check`.
- The runner asks the program and never reads the login itself.
  Rejected alternatives: no check, so that the first turn fails; a
  control where the runner user says that `claude` is signed in; and a
  sign-in through `claude auth login` from the backend. Reason: the
  backend can show the login state before the first turn, and `claude`
  stays the one owner of its login.
- The check runs with the environment of a machine turn, as
  [Environment and login](#environment-and-login) says. So the check sees
  the login that a machine turn uses.
- The runner reads the answer as JSON whatever the exit status. Reason: a
  signed-out `claude` exits with status 1 and still answers.
- The login is present when the answer has `loggedIn` set to `true`. A key
  or a token in the environment counts, as `claude` reports it.
- A failed check counts as signed out: the status is `loggedIn` set to
  `false`, with no other field. A check fails when the runner cannot read
  `agents.env_file`, or when the program does not start, gives no answer
  in 10 seconds, gives no JSON object, or gives no boolean `loggedIn`.
- The runner logs a warning for a failed check. The warning holds no
  output of the program. Reason: the output can hold account details.
- The current status is the status of the last check.

## The status in `hello`

- With the setting on, the Claude entry of `agents` in `hello` has the
  field `machineLogin`, with the current status. With the setting off, or
  when the `hello` offers no Claude, no entry has the field.
- The one exception is a host program that embeds the runner with its own
  agent driver. When that driver gives no machine login status for
  Claude, the Claude entry has no `machineLogin`. A machine turn then
  fails as [Admission](#admission) says. Rejected alternative: the runner
  sends a signed-out status for that entry. Reason: `no_login` then asks
  for a sign-in, and a sign-in cannot help.
- Each new connection gets a `hello` with the current status.
- `loginKinds` never holds `machine`. The `hello` offers the machine kind
  when `machineLogin.loggedIn` is `true`.

| Status field | Type | Meaning |
| --- | --- | --- |
| `loggedIn` | boolean | Whether `claude` has a login. |
| `authMethod` | string | Optional. The method of the login, such as `claude.ai` or `api_key`. |
| `apiProvider` | string | Optional. The provider of the model API, such as `firstParty`. |
| `email` | string | Optional. The email address of the account. |
| `subscriptionType` | string | Optional. The subscription of the account, such as `max`. |

```json
{"agent":"claude","version":"2.1.318","loginKinds":["token","api-key"],
 "machineLogin":{"loggedIn":true,"authMethod":"claude.ai",
 "apiProvider":"firstParty","email":"user@example.com","subscriptionType":"max"}}
```

- An optional field is absent when the answer does not give it. Each
  string is the text that the program gives. Rejected alternative: a
  fixed set of values. Reason: a new value of `claude` would then fail the
  check.
- The status holds no other field of the answer. Reason: no reader needs
  the organization name or ID, the expiry, or the source of the key.

## The login check

- `login.check` holds `commandId` and `agent`. It makes the runner check
  the machine login of that agent again.
- The backend sends `login.check` only when the `welcome` accepts
  `machineLogin`. It spends one ordinary slot, as
  [Command budget](protocol.md#command-budget) says.
- A `login.check` on a connection whose `welcome` did not accept
  `machineLogin` gets `runner.warning` with the code
  `command_unavailable` and its `commandId`.
- After the check, the runner sends `login.check.result` with the same
  `commandId`. Its `machineLogin` holds the new status.
- `machineLogin` is absent when the runner has no program of that agent,
  or no machine login for it, such as for Codex.
- The result is a reply outside the outbox, as
  [The outbox](protocol.md#the-outbox) says.
- Each later admission and each later `hello` use the new status.

```json
{"type":"login.check","commandId":"c-1","agent":"claude"}
```

```json
{"type":"login.check.result","commandId":"c-1",
 "machineLogin":{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}}
```

## The machine turn

A machine turn is a Claude `turn` whose credential has the login kind
`machine`:

```json
{"loginKind":"machine"}
```

- A machine credential has no `gatewayUrl` and no `token`. The runner
  ignores each other field of a machine credential.
- A backend sends a machine turn only when the Claude entry of `hello`
  has `machineLogin`.

### Admission

- A machine turn fails with `agent_unavailable` when its agent is not
  Claude, when the `hello` offers no Claude, or when the Claude entry has
  no `machineLogin`.
- A machine turn fails with `no_login` when the current status is absent
  or reports `loggedIn` as `false`.
- The runner admits a machine turn by the current status, with no new
  check. A `no_login` end does not change the status. The backend sends
  `login.check` to check again, for example after the runner user signs
  in.
- A turn of a gateway login kind keeps the admission rules of
  [Turns](turns-and-agents.md#turns).

### Environment and login

- A machine turn gets the environment of the runner, without the
  variables whose names start with `AGENT_RUNNER_`, and without
  `CLAUDECODE`. So it keeps the variables that other turns drop, such as
  `CLAUDE_CONFIG_DIR`, `ANTHROPIC_API_KEY`, `GH_TOKEN`, and the Git author
  names.
- The entries of `agents.env_file` pass the same rule.
- The runner gives a machine turn no profile folder and no Claude config
  folder of its own. Claude uses its own login, such as the macOS
  keychain or `~/.claude`, and its own config folder.
- The runner asks for no prompt cache length. Claude chooses it from its
  own login.
- Claude reads the user, project, and local settings in a machine turn.
  Other turns read only the project settings. Reason: `claude auth status`
  reads the user settings, such as a key helper or an `env` block, and the
  turn must use the same login.
- A machine turn runs with no approval prompts, as every turn does.
  Rejected alternatives: a one-time notice, approvals before each risky
  step, and a mode picker. Reason: an agent on the device of the runner
  user then acts with the full rights of that user, as in a terminal.
- A machine turn gets the MCP servers of
  [Instructions, MCP servers, and the commit author](turns-and-agents.md#instructions-mcp-servers-and-the-commit-author)
  and no other. Rejected alternative: the MCP settings of the runner user.
  Reason: `agents.mcp_file` and `agents.mcp_entries` already let a host
  pass those servers.
- The commit author applies as for every turn.
- A machine turn has no turn token, no gateway, and no revocation call.
- Git gets no credential helper of the runner in a machine turn. Git
  uses the own settings and saved logins of the runner user.

### Login failures

- A machine turn fails with `no_login` when Claude gives a failed result
  after a login error: `authentication_failed`, `oauth_org_not_allowed`,
  or `cloud_credential_error`. This covers a missing, expired, or refused
  login.
- The message of the error is `The agent program has no working login.`
- The code is in snake case. Rejected alternative: `no-login`. Reason:
  each other turn end code uses snake case.
- A turn of a gateway login kind ends after these errors as after any
  other failure of the agent.

### Conversations

- A machine turn keeps its conversation in the Claude config folder of
  the runner user. A turn of a gateway login kind keeps it in a folder of
  the runner.
- So a Claude thread that changes between the machine kind and a gateway
  kind fails its resume with `resume_failed`.

## Versions

### Claude versions

- With the setting on, the `hello` also offers Claude at a later version
  than the named version, the version that the runner release names.
  The offer gives the version that the program reports.
- For a later version, `loginKinds` is empty. So a turn of a gateway login
  kind fails with `agent_unavailable`, as [Turns](turns-and-agents.md#turns)
  says. A machine turn and the status check run as on the named version.
- A later version has a higher semantic-version precedence. A pre-release
  of the named version, or a version that is not semantic, is not later.
- Rejected alternative: only the named version. Reason: `claude` updates
  itself by default, so it soon passes the named version.
- Rejected alternative: an upper bound. Reason: a patch release can also
  make a change, and a `claude` past the bound shows as missing.
- Rejected alternative: a second `claude` of the named version. Reason: it
  reads the data of a newer `claude`, and macOS can ask for keychain access.

```json
{"agent":"claude","version":"2.1.348","loginKinds":[],"machineLogin":{"loggedIn":true}}
```

### Protocol version

- The machine login needs no new protocol version. The `hello` field is
  optional, and the capability is new, as [Versions](protocol.md#versions)
  allows.
- An empty `loginKinds` needs no new protocol version either. Version 1
  reads a list of any length, and the field stays present.
- Rejected alternative: `machine` as a value of `loginKinds`. Reason: a
  reader of version 1 cannot read a login kind that it does not know. So
  that change needs version 2, and a receiver closes each connection of a
  version that it does not support.

## Accepted risks

- The agent process and each process of a machine turn can read and
  spend the own login of the runner user and each value of the
  environment of the runner. Reason: Claude then acts as it does in the
  terminal of that user.
- The status gives the email address of the login to the backend.
- A later `claude` can change a flag, a frame, or the answer of its status
  check. A machine turn can then fail, or wait until the host stops it.
  The check can report a signed-in `claude` as signed out. This lasts
  until a runner release supports that version.
- Accepted risk, decided on 2026-12-17: the output filter does not mask
  the logins of the runner user in a machine turn, such as a key in its
  environment or keychain. When the agent prints one, the runner saves it
  in the state file and sends it to the backend unmasked. A backend on
  another device makes the harm larger.
