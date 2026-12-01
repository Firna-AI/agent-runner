//! Fixtures for the local transport peers.

use std::future::Future;
use std::time::Duration;

use runner_protocol::codec::Message;
use runner_protocol::envelope::Confirm;
use runner_protocol::ids::StreamId;
use runner_protocol::wire::Count;
use runner_transport::Transport;
use runner_transport::error::Error;
use runner_transport::websocket::{self, AcceptedWebSocket};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::time::timeout;

pub(super) fn confirmation(number: u64) -> Message {
    Message::Confirm(Confirm {
        stream_id: StreamId::new("integration-stream").unwrap(),
        through_event_number: Count::new(number).unwrap(),
    })
}

pub(super) fn failure<T>(result: Result<T, Error>) -> Error {
    match result {
        Ok(_) => panic!("expected a transport error"),
        Err(error) => error,
    }
}

pub(super) async fn loopback() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/runner", listener.local_addr().unwrap());
    (listener, url)
}

pub(super) async fn transport_pair(token: &str) -> (Box<dyn Transport>, AcceptedWebSocket) {
    let (listener, url) = loopback().await;
    let temp = tempdir().unwrap();
    let token_file = temp.path().join("token");
    tokio::fs::write(&token_file, format!("{token}\n"))
        .await
        .unwrap();
    let token = websocket::read_token(&token_file).await.unwrap();
    let (runner, backend) = tokio::join!(
        websocket::connect(&url, &token),
        accept_websocket(&listener)
    );
    (runner.unwrap(), backend)
}

pub(super) async fn accept_websocket(listener: &TcpListener) -> AcceptedWebSocket {
    let (stream, _) = listener.accept().await.unwrap();
    websocket::accept(stream).await.unwrap()
}

pub(super) async fn within<F: Future>(future: F) -> F::Output {
    timeout(Duration::from_secs(10), future)
        .await
        .expect("local transport exchange did not finish")
}
