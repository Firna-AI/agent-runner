//! HTTP upgrade validation over in-memory streams.

use base64::{Engine, engine::general_purpose::STANDARD};
use http::header::HeaderValue;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use runner_protocol::sensitive::SensitiveString;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};

use crate::bearer::authorization;
use crate::error::{Error, Operation};
use crate::frame::Transport;

use super::{AcceptedWebSocket, accept, connect_stream};

const RFC_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const RFC_SAMPLE_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
const RFC_SAMPLE_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const VALID_UPGRADE_REQUEST: &str = "GET /runner HTTP/1.1\r\nHost: localhost\r\n\
    Upgrade: websocket\r\nConnection: Upgrade\r\n\
    Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
    Authorization: Bearer sample-token\r\n\r\n";

#[tokio::test]
async fn client_refuses_a_hex_websocket_accept_value() {
    let result = client_upgrade(Some("0123456789abcdef0123456789abcdef01234567"), "").await;
    assert_eq!(
        result.err(),
        Some(Error::WebSocket {
            operation: Operation::Upgrade,
        })
    );
}

#[tokio::test]
async fn client_requires_its_accept_and_rejects_unsolicited_upgrade_options() {
    assert_eq!(client_upgrade(None, "").await.err(), None);

    for (case, accept, header) in [
        (
            "accept from a different request",
            Some(RFC_SAMPLE_ACCEPT),
            "",
        ),
        (
            "unsolicited extension",
            None,
            "Sec-WebSocket-Extensions: permessage-deflate\r\n",
        ),
        (
            "unsolicited subprotocol",
            None,
            "Sec-WebSocket-Protocol: example\r\n",
        ),
    ] {
        assert_eq!(
            client_upgrade(accept, header).await.err(),
            Some(Error::WebSocket {
                operation: Operation::Upgrade,
            }),
            "{case}"
        );
    }
}

#[tokio::test]
async fn client_refuses_a_switching_protocols_response_with_conflicting_upgrade_headers() {
    let result = client_upgrade(None, "Upgrade: h2c\r\n").await;
    assert_eq!(
        result.err(),
        Some(Error::WebSocket {
            operation: Operation::Upgrade,
        })
    );
}

#[tokio::test]
async fn server_refuses_a_websocket_key_that_encodes_15_bytes() {
    let request = VALID_UPGRADE_REQUEST.replacen(RFC_SAMPLE_KEY, "YWJjZGVmZ2hpamtsbW5v", 1);
    assert_eq!(
        server_upgrade(&request).await.err(),
        Some(Error::InvalidUpgradeRequest)
    );
}

#[tokio::test]
async fn server_refuses_invalid_websocket_upgrade_requests() {
    for (case, valid, invalid) in [
        ("request method", "GET ", "POST "),
        ("HTTP version", "HTTP/1.1", "HTTP/1.0"),
        ("missing Host", "Host: localhost\r\n", ""),
        ("missing Upgrade", "Upgrade: websocket\r\n", ""),
        ("missing Connection", "Connection: Upgrade\r\n", ""),
        (
            "WebSocket version",
            "Sec-WebSocket-Version: 13",
            "Sec-WebSocket-Version: 12",
        ),
        (
            "invalid key alphabet",
            RFC_SAMPLE_KEY,
            "dGhlIHNhbXBsZSBub25j_Q==",
        ),
    ] {
        let request = VALID_UPGRADE_REQUEST.replacen(valid, invalid, 1);
        assert_eq!(
            server_upgrade(&request).await.err(),
            Some(Error::InvalidUpgradeRequest),
            "{case}"
        );
    }
}

#[tokio::test]
async fn server_requires_the_bearer_authorization_scheme() {
    let request = VALID_UPGRADE_REQUEST.replacen("Bearer ", "Basic ", 1);
    assert_eq!(
        server_upgrade(&request).await.err(),
        Some(Error::InvalidBearerToken)
    );
}

#[test]
fn client_authorization_accepts_a_token_at_the_limit_and_rejects_larger_tokens() {
    let limit = 32 * 1024;
    let at_limit = SensitiveString::new("a".repeat(limit));
    assert_eq!(
        authorization(&at_limit).map(|header| header.as_bytes().len()),
        Ok(32_775)
    );

    let over_limit = SensitiveString::new("a".repeat(limit + 1));
    assert_eq!(
        authorization(&over_limit).err(),
        Some(Error::InvalidBearerToken)
    );
}

async fn server_upgrade(request: &str) -> Result<AcceptedWebSocket, Error> {
    let (mut peer, server) = duplex(4096);
    peer.write_all(request.as_bytes()).await.unwrap();
    accept(server).await
}

async fn client_upgrade(
    accept_override: Option<&str>,
    extra_header: &str,
) -> Result<Box<dyn Transport>, Error> {
    let (client, peer) = duplex(4096);
    let uri = "ws://localhost/runner".parse().unwrap();
    let authorization = HeaderValue::from_static("Bearer sample-token");
    let respond = async {
        let mut peer = BufReader::new(peer);
        let mut request = String::new();
        loop {
            let start = request.len();
            assert!(peer.read_line(&mut request).await.unwrap() > 0);
            if &request[start..] == "\r\n" {
                break;
            }
        }
        let key = request
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("Sec-WebSocket-Key"))
            .map(|(_, value)| value.trim())
            .expect("the client sends a WebSocket key");
        let challenge = format!("{key}{RFC_GUID}");
        let expected = STANDARD.encode(digest(&SHA1_FOR_LEGACY_USE_ONLY, challenge.as_bytes()));
        let accept = accept_override.unwrap_or(&expected);
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n{extra_header}\r\n"
        );
        peer.write_all(response.as_bytes()).await.unwrap();
        peer.shutdown().await.unwrap();
    };

    let (result, ()) = tokio::join!(connect_stream(client, &uri, &authorization), respond);
    result
}
