//! WebSocket transport tests with loopback peers.

use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, Ordering};

use log::{LevelFilter, Log, Metadata, Record};
use runner_protocol::sensitive::SensitiveString;
use runner_transport::error::{Error, Operation};
use runner_transport::websocket;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_tungstenite::client_async;

use super::common::{confirmation, failure, loopback, transport_pair, within};

const PEER_TOKEN: &str = "sample-peer-token";
const TRACE_TOKEN: &str = "sample-private-trace-token";

#[tokio::test]
async fn websocket_exchanges_frames_and_redacts_the_upgrade_token() {
    within(async {
        log::set_logger(&LOGGER).unwrap();
        log::set_max_level(LevelFilter::Trace);

        let (runner, accepted) = transport_pair(TRACE_TOKEN).await;
        assert_eq!(accepted.token.expose(), TRACE_TOKEN);
        let debug = format!("{accepted:?}");
        assert!(debug.contains("[redacted]"));
        assert!(!debug.contains(TRACE_TOKEN));

        let first = confirmation(21);
        let second = confirmation(22);
        let (to_runner, to_backend, runner_sent, backend_sent) = tokio::join!(
            runner.receive(),
            accepted.transport.receive(),
            runner.send(&first),
            accepted.transport.send(&second),
        );
        runner_sent.unwrap();
        backend_sent.unwrap();
        assert_eq!(to_backend.unwrap().unwrap().decode().unwrap(), first);
        assert_eq!(to_runner.unwrap().unwrap().decode().unwrap(), second);
        assert!(!LOGGER.found.load(Ordering::Relaxed));
    })
    .await;
}

#[tokio::test]
async fn websocket_refuses_cleartext_urls_that_do_not_name_loopback() {
    within(async {
        let token = SensitiveString::new(PEER_TOKEN);
        let result = websocket::connect("ws://0.0.0.0:9/runner", &token).await;
        assert_eq!(failure(result), Error::NonLoopbackWebSocket);
    })
    .await;
}

#[tokio::test]
async fn secure_urls_start_tls_before_sending_http_authorization() {
    within(async {
        let (listener, url) = loopback().await;
        let secure_url = url.replacen("ws:", "wss:", 1);
        let token = SensitiveString::new(PEER_TOKEN);
        let read_prefix = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut first = [0; 1];
            stream.read_exact(&mut first).await.unwrap();
            first
        };

        let (result, prefix) = tokio::join!(websocket::connect(&secure_url, &token), read_prefix);
        assert_eq!(prefix, [0x16]);
        assert!(matches!(
            failure(result),
            Error::Io {
                operation: Operation::Upgrade,
                ..
            }
        ));
    })
    .await;
}

#[tokio::test]
async fn websocket_upgrade_errors_keep_the_status_and_drop_peer_text() {
    within(async {
        let (listener, url) = loopback().await;
        let token = SensitiveString::new(PEER_TOKEN);
        let reject = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                assert!(stream.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\n\r\n{PEER_TOKEN}",
                PEER_TOKEN.len()
            );
            stream
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        };

        let (result, ()) = tokio::join!(websocket::connect(&url, &token), reject);
        let error = failure(result);
        assert_eq!(error, Error::UpgradeRefused { status: 403 });
        assert!(!format!("{error:?} {error}").contains(PEER_TOKEN));
    })
    .await;
}

#[tokio::test]
async fn websocket_accept_requires_a_bearer_header() {
    within(async {
        let (listener, url) = loopback().await;
        let peer = async {
            let tcp = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            client_async(url, tcp).await.unwrap()
        };
        let server = async {
            let (stream, _) = listener.accept().await.unwrap();
            websocket::accept(stream).await
        };

        let (_, result) = tokio::join!(peer, server);
        assert_eq!(failure(result), Error::MissingBearerToken);
    })
    .await;
}

#[tokio::test]
async fn websocket_accept_rejects_two_authorization_headers() {
    within(async {
        let (listener, _) = loopback().await;
        let mut peer = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        peer.write_all(
            b"GET /runner HTTP/1.1\r\nHost: localhost\r\n\
              Upgrade: websocket\r\nConnection: Upgrade\r\n\
              Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
              Authorization: Bearer sample-peer-token\r\n\
              authorization: Bearer sample-second-token\r\n\r\n",
        )
        .await
        .unwrap();
        let (stream, _) = listener.accept().await.unwrap();

        assert_eq!(
            websocket::accept(stream).await.err(),
            Some(Error::InvalidBearerToken)
        );
    })
    .await;
}

#[tokio::test]
async fn websocket_rejects_an_http_request_target_with_a_fragment() {
    within(async {
        let (listener, _) = loopback().await;
        let mut peer = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        peer.write_all(
            b"GET /runner#fragment HTTP/1.1\r\nHost: localhost\r\n\
              Upgrade: websocket\r\nConnection: Upgrade\r\n\
              Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
              Authorization: Bearer sample-peer-token\r\n\r\n",
        )
        .await
        .unwrap();
        let (stream, _) = listener.accept().await.unwrap();

        assert_eq!(
            failure(websocket::accept(stream).await),
            Error::InvalidUpgradeRequest
        );
    })
    .await;
}

#[tokio::test]
async fn unfinished_http_upgrade_stops_at_its_byte_budget() {
    within(async {
        let (listener, _) = loopback().await;
        let mut peer = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let mut request = b"GET /runner HTTP/1.1\r\nHost: localhost\r\nX-Extra: ".to_vec();
        request.resize(32 * 1024, b'x');
        let server = async {
            let (stream, _) = listener.accept().await.unwrap();
            websocket::accept(stream).await
        };
        let (written, result) = tokio::join!(peer.write_all(&request), server);
        written.unwrap();

        assert_eq!(
            failure(result),
            Error::Io {
                operation: Operation::Upgrade,
                kind: ErrorKind::InvalidData,
            }
        );
    })
    .await;
}

static LOGGER: TokenLogger = TokenLogger {
    found: AtomicBool::new(false),
};

struct TokenLogger {
    found: AtomicBool,
}

impl Log for TokenLogger {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &Record<'_>) {
        if record.args().to_string().contains(TRACE_TOKEN) {
            self.found.store(true, Ordering::Relaxed);
        }
    }

    fn flush(&self) {}
}
