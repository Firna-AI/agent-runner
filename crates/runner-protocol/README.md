# runner-protocol

The runner and the backend use this crate to exchange protocol version 1
messages as UTF-8 JSON.

## Responsibilities

- Define handshake messages, commands, numbered events, and direct replies.
- Validate wire IDs and number ranges.
- Encode compact JSON, decode one message, and check its byte limits.
- Prepare oversized tool details as a complete set of bounded event parts.

## What This Crate Does

The codec counts received bytes when it decodes and compact JSON bytes when
it encodes. It checks the transport, command, event envelope, and file-event
limits. It ignores unknown built-in fields and preserves extension fields.
Unknown message types have a typed error that retains the discriminator for
explicit inspection. Formatted codec errors omit message contents.
`decode_welcome` marks invalid tool entries without retaining their
payload. General message decoding returns the valid tools in `Welcome`.

Check an event at its prospective outbox position with
`limits::check_event_size`. For tool updates, normalize UTF-16 input if
needed, apply the output filter, and pass the full detail to
`tool_details::prepare_tool_update`. Size the parts with their eventual
stream ID, event numbers, and timestamp. Save all parts together in the
outbox.

`SensitiveString` and opaque JSON objects redact their contents in
`Debug` output. Wire encoding includes their values for the intended
receiver.

## Quick Start

```rust
use runner_protocol::codec::{Message, decode, encode};

let input = br#"{"type":"confirm","streamId":"stream-1","throughEventNumber":42}"#;
let Message::Confirm(confirm) = decode(input)? else {
    return Err("expected an acknowledgment".into());
};
let reply_bytes = encode(&Message::Confirm(confirm))?;
# let _ = reply_bytes;
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Development

```bash
cargo test --locked -p runner-protocol
```

### Key Code

- `Message`, `decode`, and `encode` handle one wire object. [Codec](src/codec.rs)
- `Hello`, `Welcome`, versions, and capabilities negotiate a connection. [Handshake](src/handshake.rs)
- `EventEnvelope` and `Confirm` carry outbox positions. [Envelope](src/envelope.rs)
- `Command`, `Event`, and `Reply` group the traffic by role.
  [Commands](src/commands.rs) · [Events](src/events.rs) · [Replies](src/replies.rs)
- Turn credentials share their gateway URL parser with the runner and
  the gateway clients. Agent choices and turn events share thread and turn IDs.
  [Turns](src/turns.rs) · [Credentials](src/credentials.rs) · [Turn events](src/turn_events.rs)
- Reports and queries carry files, resources, ports, and skills.
  [Files](src/files/mod.rs) · [Stats](src/stats.rs) · [Optional reports](src/optional_reports.rs)
- Secret approvals and backend tool calls have separate request identities.
  [Secrets](src/secrets.rs) · [Backend tools](src/backend_tools.rs)
- Extensions carry adopter-defined fields. Refusal markers record rejected
  events. [Extensions](src/extensions.rs) · [Refusals](src/refusals.rs)
- Validated IDs, numbers, and redacted values support the wire types.
  [IDs](src/ids.rs) · [Wire values](src/wire.rs) · [Sensitive data](src/sensitive.rs)
- Event size checks and tool-detail splitting run before numbering.
  [Limits](src/limits.rs) · [Tool details](src/tool_details.rs)

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Runner protocol](../../docs/protocol.md)
