# runner-transport

Use this crate on either side of a runner protocol connection. Its
`Transport` trait gives each connection an independent reader and writer.

## Responsibilities

- Dial WebSocket and Unix socket endpoints from the runner.
- Attach to standard input and output or other inherited pipes.
- Upgrade an accepted WebSocket stream and return its presented bearer token.
- Frame messages within the protocol's 8 MiB transport limit.
- Give the runner the next reconnect delay.

## What This Crate Does

`Transport::send` encodes a message with the protocol codec. WebSocket
sends one text frame. Stdio and Unix sockets append one newline to compact
JSON. The newline does not count toward the payload limit.

`Transport::receive` yields a bounded `Frame` or an end-of-stream marker.
The frame keeps the original bytes so the receiver can inspect a refused
event. Use `Frame::decode` for the typed message and its protocol limits.
An incomplete line at EOF fails, and an oversized frame ends the reader.
A cancelled receive preserves partial input. Replace the connection if a
send was interrupted during a write.

WebSocket clients use Rustls and the system trust store for `wss`. The
`ws` scheme accepts loopback IPs or `localhost`, which dials loopback
addresses directly. The credential is a bearer token read from a file.
The backend supplies its accepted stream with any required TLS already
established. Its upgrade extracts the token so the backend can verify it
before sending `welcome`.

Incoming HTTP upgrades have a 32 KiB read budget. That budget ends after
the upgrade. Incoming WebSocket fragments may form a single text message
within the protocol limit.

`ReconnectBackoff` supplies 1, 2, 4, 8, 16, and then 30 seconds. Reset it
after the runner receives `welcome`.

## Quick Start

```rust
use std::path::Path;

use runner_protocol::codec::Message;
use runner_protocol::handshake::Hello;
use runner_transport::Transport;
use runner_transport::error::Error;
use runner_transport::websocket;

async fn dial(
    url: &str,
    token_file: &Path,
    hello: Hello,
) -> Result<Box<dyn Transport>, Error> {
    let token = websocket::read_token(token_file).await?;
    let transport = websocket::connect(url, &token).await?;
    transport.send(&Message::Hello(hello)).await?;
    Ok(transport)
}
```

## Development

```bash
cargo test --locked -p runner-transport
```

### Key Code

- `Transport` and `Frame` define send, receive, and decode. [Frames](src/frame.rs)
- `websocket::read_token` loads the runner token. `websocket::connect`
  dials with the loaded token. `websocket::accept`
  upgrades an accepted backend stream. [WebSocket](src/websocket.rs)
- `stdio::process` uses standard streams. `stdio::attach` uses caller
  streams. [Stdio](src/stdio.rs)
- `unix::connect` dials a socket. `unix::from_stream` wraps an open socket.
  [Unix sockets](src/unix.rs)
- `ReconnectBackoff` computes reconnect delays. [Backoff](src/backoff.rs)

### Related Docs

- [Architecture](../../docs/architecture.md#crates)
- [Runner protocol](../../docs/protocol.md)
