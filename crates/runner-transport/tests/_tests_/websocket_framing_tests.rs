//! WebSocket framing tests with local transport and interoperability peers.

use futures::{SinkExt, StreamExt};
use http::header::{AUTHORIZATION, HeaderValue};
use runner_protocol::codec;
use runner_protocol::ids::StreamId;
use runner_protocol::limits::MAX_TRANSPORT_BYTES;
use runner_transport::error::Error;
use runner_transport::websocket::{self, AcceptedWebSocket};
use tempfile::tempdir;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::server::Request;
use tokio_tungstenite::{WebSocketStream, accept_hdr_async, client_async};

use super::common::{accept_websocket, confirmation, loopback, transport_pair, within};

#[tokio::test]
async fn websocket_client_uses_the_loaded_token_and_exchanges_frames() {
    within(async {
        let (listener, url) = loopback().await;
        let url = format!("{url}?source=test");
        let temp = tempdir().unwrap();
        let token_file = temp.path().join("token");
        tokio::fs::write(&token_file, " \tsample-client-token\n")
            .await
            .unwrap();
        let token = websocket::read_token(&token_file).await.unwrap();
        tokio::fs::write(&token_file, "rotated-client-token")
            .await
            .unwrap();
        let to_client = confirmation(19);
        let to_server = confirmation(20);
        let client = async {
            let runner = websocket::connect(&url, &token).await.unwrap();
            let frame = runner.receive().await.unwrap().unwrap();
            assert_eq!(frame.decode().unwrap(), to_client);
            runner.send(&to_server).await.unwrap();
        };
        let server = async {
            let (stream, _) = listener.accept().await.unwrap();
            #[expect(
                clippy::result_large_err,
                reason = "Tungstenite requires its HTTP response error in the handshake callback"
            )]
            let mut peer = accept_hdr_async(stream, |request: &Request, response| {
                assert_eq!(
                    request.uri().path_and_query().unwrap().as_str(),
                    "/runner?source=test"
                );
                assert_eq!(
                    request.headers()[AUTHORIZATION],
                    "Bearer sample-client-token"
                );
                Ok(response)
            })
            .await
            .unwrap();
            let text = String::from_utf8(codec::encode(&to_client).unwrap()).unwrap();
            peer.send(Message::Text(text.into())).await.unwrap();
            let expected = String::from_utf8(codec::encode(&to_server).unwrap()).unwrap();
            assert_eq!(
                peer.next().await.unwrap().unwrap(),
                Message::Text(expected.into())
            );
        };
        tokio::join!(client, server);
    })
    .await;
}

#[tokio::test]
async fn token_file_enforces_size_and_bearer_syntax() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("token");
    let limit = 32 * 1024;
    for (case, contents, expected) in [
        ("at the limit", "a".repeat(limit), Ok(limit)),
        (
            "over the limit",
            "a".repeat(limit + 1),
            Err(Error::InvalidBearerToken),
        ),
        (
            "empty after trimming",
            " \n".into(),
            Err(Error::InvalidBearerToken),
        ),
        (
            "invalid alphabet",
            "sample=token".into(),
            Err(Error::InvalidBearerToken),
        ),
    ] {
        tokio::fs::write(&path, contents).await.unwrap();
        let result = websocket::read_token(&path)
            .await
            .map(|token| token.expose().len());
        assert_eq!(result, expected, "{case}");
    }
}

#[tokio::test]
async fn websocket_message_at_the_payload_limit_survives_the_upgrade_budget() {
    within(async {
        let (runner, accepted) = transport_pair("sample-large-frame-token").await;
        let mut message = confirmation(42);
        let padding = MAX_TRANSPORT_BYTES - codec::encode(&message).unwrap().len();
        let codec::Message::Confirm(confirm) = &mut message else {
            panic!("expected a confirmation");
        };
        confirm.stream_id =
            StreamId::new(confirm.stream_id.as_str().to_owned() + &"x".repeat(padding)).unwrap();

        let (written, frame) = tokio::join!(accepted.transport.send(&message), runner.receive(),);
        written.unwrap();
        let frame = frame.unwrap().unwrap();
        assert_eq!(frame.as_bytes().len(), 8_388_608);
        assert_eq!(frame.decode().unwrap(), message);
    })
    .await;
}

#[tokio::test]
async fn websocket_server_rejects_an_oversized_text_frame() {
    within(async {
        let (mut peer, accepted) = raw_peer_pair().await;
        let giant = Message::Text("x".repeat(MAX_TRANSPORT_BYTES + 1).into());
        let result = tokio::select! {
            result = accepted.transport.receive() => result,
            result = peer.send(giant) => {
                result.unwrap();
                accepted.transport.receive().await
            }
        };

        assert_eq!(result.unwrap_err(), Error::FrameTooLarge);
        assert_eq!(accepted.transport.receive().await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn websocket_control_frames_do_not_reach_the_protocol() {
    within(async {
        let (mut peer, accepted) = raw_peer_pair().await;
        let ping = Message::Ping(b"ping".to_vec().into());
        let expected_pong = Message::Pong(b"ping".to_vec().into());
        let message = confirmation(25);
        let text = String::from_utf8(codec::encode(&message).unwrap()).unwrap();
        let write = async {
            peer.send(ping).await.unwrap();
            assert_eq!(peer.next().await.unwrap().unwrap(), expected_pong);
            peer.send(Message::Text(text.into())).await.unwrap();
        };
        let (frame, ()) = tokio::join!(accepted.transport.receive(), write);
        assert_eq!(frame.unwrap().unwrap().decode().unwrap(), message);
    })
    .await;
}

#[tokio::test]
async fn websocket_does_not_deliver_binary_messages_as_protocol_frames() {
    within(async {
        let (mut peer, accepted) = raw_peer_pair().await;
        peer.send(Message::Binary(b"{\"type\":\"confirm\"}".to_vec().into()))
            .await
            .unwrap();

        assert_eq!(
            accepted.transport.receive().await.unwrap_err(),
            Error::ExpectedText
        );
    })
    .await;
}

async fn raw_peer_pair() -> (WebSocketStream<TcpStream>, AcceptedWebSocket) {
    let (listener, url) = loopback().await;
    let peer = async {
        let stream = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let mut request = url.into_client_request().unwrap();
        request.headers_mut().insert(
            AUTHORIZATION,
            HeaderValue::from_static("Bearer sample-peer-token"),
        );
        client_async(request, stream).await.unwrap().0
    };
    tokio::join!(peer, accept_websocket(&listener))
}
