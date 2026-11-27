//! Client upgrade response validation over an in-memory stream.

use http::header::HeaderValue;
use tokio::io::{AsyncWriteExt, duplex};

use crate::error::{Error, Operation};

use super::connect_stream;

#[tokio::test]
async fn client_refuses_a_hex_websocket_accept_value() {
    let (client, mut peer) = duplex(4096);
    peer.write_all(
        b"HTTP/1.1 101 Switching Protocols\r\n\
          Upgrade: websocket\r\n\
          Connection: Upgrade\r\n\
          Sec-WebSocket-Accept: 0123456789abcdef0123456789abcdef01234567\r\n\
          \r\n",
    )
    .await
    .unwrap();
    peer.shutdown().await.unwrap();

    let uri = "ws://localhost/runner".parse().unwrap();
    let authorization = HeaderValue::from_static("Bearer sample-token");
    let result = connect_stream(client, &uri, &authorization).await;

    assert_eq!(
        result.err(),
        Some(Error::WebSocket {
            operation: Operation::Upgrade,
        })
    );
}
