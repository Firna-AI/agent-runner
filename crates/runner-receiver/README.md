# runner-receiver

Backends use `runner-receiver` to accept connections from runners and
exchange typed protocol messages. The crate re-exports `runner-protocol`
as `protocol`, `runner-transport` as `transport`, and the `async_trait`
attribute for implementing its traits.

## Responsibilities

- Hand the runner's hello and any WebSocket bearer to backend policy.
- Commit each numbered event or refusal with its cursor and confirm it.
- Track turn ends, assemble tool details, and request report repairs.
- Deliver secret requests and backend tool calls, and send their answers.

## What This Crate Does

Implement `Acceptance` to authorize the runner and choose the welcome
options. Call `Receiver::accept` on a Tokio runtime with the accepted
transport, an `Arc<dyn RunnerStore>`, and the policy. Pass the token from
`transport::websocket::AcceptedWebSocket` for a WebSocket, or `None` for
a local transport. Use `Receiver::next` for committed event notifications
and connection-local replies. Clone `CommandSender` to send typed commands
while reading notifications.

The receiver tracks ordinary commands and app notes separately when both
allowances are active. Automatic report repairs use ordinary slots.
`CommandSender::send` can wait for a grant. Continue calling
`Receiver::next` while a send is pending. A Stop for a pending or running
turn can go through while both allowances are empty. Replies to runner
tool calls and secret requests can also go through.
[Command budget](../../docs/protocol.md#command-budget)

`CommandSender::send` returns `Error::CapabilityNotAccepted` for a
command whose capability the `welcome` did not accept. `login.check`
needs the `machineLogin` capability, and its `login.check.result` comes
from `Receiver::next` as a connection-local reply. A machine `turn` needs
no capability. Send it only when the Claude offer in `hello` has
`machineLogin`.
[Machine login](../../docs/machine-login.md)

Advertise backend tools in `WelcomeOptions::tools`. Handle committed
`SecretRequest` and `ToolCall` events with backend policy. Send the result
using `CommandSender::grant_secrets`, `deny_secrets`, or `reply_to_tool`.
Give each answer a command ID and keep that ID when retrying an answer.

Implement `RunnerStore` with a transaction per receipt. `RunnerState`
provides the transitions for the cursor, turn identities, read app notes,
pending tool details, file report revisions, and repair commands. Commit
the updated state and `StoredReceipt` together. The receipt history is the durable
source for application processing after a restart and across overlapping
connections. Apply a multipart file report when its final accepted part
arrives, using the stored parts of that revision. `EventDelivery::ended_turn`
identifies the first end, including one recorded by a refusal.
`CommandSender::send` returns `Error::TurnEnded` for a `turn` or `stop`
whose end the backend already stored. A `RunnerStore` reports this outcome
from `prepare_command` using `CommandPreparation::TurnEnded`.
For a Stop lookup with `check_turn_only`, `prepare_command` returns
`CommandPreparation::TurnUnknown` if the turn is missing. This lookup
leaves the store unchanged.
`prepare_command` also returns note IDs already covered by committed
`notice.read` receipts. The sender omits those notes and skips a `notice`
whose notes are all read.

## Quick Start

```bash
cargo run --locked -p runner-receiver --example memory_backend
```

The example connects a simulated runner to a `MemoryStore` over an
in-process pipe and shows the handshake, typed commands, confirmation,
deduplication, and repair of a refused report.

## Development

```bash
cargo test --locked -p runner-receiver
```

### Key Code

- [`Receiver`](src/receiver.rs) accepts a hello and exposes the notification stream.
- [`RunnerStore` and `RunnerState`](src/store.rs) define the storage boundary and receipt transitions.
- [`CommandSender`](src/command.rs) sends commands and registers new turn identities.
- [Secret and tool replies](src/secrets.rs) send answers tied to a committed request or call.
- [`MemoryStore`](src/memory.rs) implements the storage boundary for tests and examples. It reloads its in-memory JSON state on each state operation.

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Runner protocol](../../docs/protocol.md)
- [Refusals and repairs](../../docs/refusals.md)
- [Secrets](../../docs/secrets.md)
- [Machine login](../../docs/machine-login.md)
