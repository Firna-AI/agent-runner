# Refusals and repairs

This doc holds the requirements and the decisions in force for refused
events. It covers the events that the receiver refuses for good, and the
repair of a refused report. The terms are those of the
[architecture doc](architecture.md#terms). The
[outbox](protocol.md#the-outbox) gives the confirms and the cursor.
It also defines the `event_withheld` warning that the runner sends when a
queued event's capability or extension is declined.

## Refusals

The receiver refuses an event for good for one of three reasons:

- `too_large`: the envelope passes the event limit.
- `invalid`: the receiver cannot read the event or does not know its type,
  or the event belongs to a capability or extension that `welcome` did
  not accept.
- `turn_not_active`: the event names a turn that the backend does not
  know. The backend knows each turn that it sent, and each subagent turn
  after its `turn.started` in this stream. This rule also applies to
  events carried into a fresh stream after a lower cursor.

These rules apply to a refusal:

- The receiver stores one refusal marker before it confirms the event. The
  marker holds `streamId`, `eventNumber`, `eventType`, `reason`, and
  `repairFailed`. A type that the receiver cannot identify as a built-in
  event shows as `unknown`. The marker carries no payload.
- A confirmed marker advances the cursor, so one bad event never blocks
  the stream. A duplicate gives no second marker.
- A refused `turn.completed` or `turn.failed` still ends its known turn.
  The backend applies the same [command and confirmation rules](turns-and-agents.md#turns).
- A refused `tool.detail.part` gives a marker with the type `tool.updated`.
- A late event of a turn that started and ended is not refused. The
  backend stores it in that turn. It never reopens the turn or changes its
  end. Reason: after a reconnect, the runner resends the unconfirmed
  events of ended turns.
- A carried multipart event or file delta follows the usual rules in the
  new stream. The receiver refuses it if a required earlier part or base
  revision is missing. A refused file report can request a full report.

## Repairs

- After the receiver refuses a full file report, a tree delta, a
  `ports.updated`, or a `skills.updated`, it sends one `report.refresh`
  of that kind. A refused delta asks for a full tree. Each kind has at
  most one open request.
- When the receiver refuses the replacement too, the repair fails. That
  marker carries `repairFailed: true`, and no new request follows.
- A stored complete report of a kind ends its repair, whether open or
  failed. The next refusal of that kind opens a new repair.
