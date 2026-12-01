//! End-to-end checks for newline framing over pipes and sockets.

use std::task::Poll;

use futures::poll;
use runner_protocol::codec::{self, Message};
use runner_protocol::error as protocol_error;
use runner_protocol::limits::MAX_TRANSPORT_BYTES;
use runner_transport::error::Error;
use runner_transport::{Transport, stdio, unix};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex, empty, sink, split};
use tokio::net::UnixListener;

use super::common::{confirmation, within};

#[tokio::test]
async fn stdio_sends_compact_lines_and_preserves_complete_frames_for_decoding() {
    within(async {
        let (runner, mut host) = duplex(128);
        let (input, output) = split(runner);
        let runner = stdio::attach(input, output);
        let outgoing = confirmation(1);
        let mut expected = codec::encode(&outgoing).unwrap();
        expected.push(b'\n');
        let incoming = b"{\"type\":\"future.command\",\"commandId\":\"cmd\"}";

        let host_exchange = async {
            let mut bytes = vec![0; expected.len()];
            host.read_exact(&mut bytes).await.unwrap();
            assert_eq!(bytes, expected);
            host.write_all(incoming).await.unwrap();
            host.write_all(b"\n").await.unwrap();
            host.shutdown().await.unwrap();
        };
        let (frame, sent, ()) =
            tokio::join!(runner.receive(), runner.send(&outgoing), host_exchange);
        sent.unwrap();
        let frame = frame.unwrap().unwrap();
        assert_eq!(frame.as_bytes(), incoming);
        assert_eq!(
            frame.decode().unwrap_err(),
            Error::Protocol {
                source: protocol_error::Error::UnknownType {
                    type_name: "future.command".to_owned()
                },
            }
        );
        assert_eq!(runner.receive().await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn unix_socket_runner_dials_and_exchanges_messages_in_both_directions() {
    within(async {
        let temp = tempdir().unwrap();
        let path = temp.path().join("runner.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let accept = async {
            let (stream, _) = listener.accept().await.unwrap();
            unix::from_stream(stream)
        };
        let (runner, backend) = tokio::join!(unix::connect(&path), accept);
        let runner = runner.unwrap();

        transfer(runner.as_ref(), backend.as_ref(), &confirmation(7)).await;
        transfer(backend.as_ref(), runner.as_ref(), &confirmation(8)).await;
    })
    .await;
}

#[tokio::test]
async fn one_line_can_use_the_full_payload_budget_excluding_the_newline() {
    within(async {
        let (input, mut output) = duplex(16 * 1024);
        let runner = stdio::attach(input, sink());
        let mut bytes = vec![b'x'; MAX_TRANSPORT_BYTES];
        bytes.push(b'\n');

        let (frame, written) = tokio::join!(runner.receive(), output.write_all(&bytes));
        written.unwrap();
        let frame = frame.unwrap().unwrap();
        assert_eq!(frame.as_bytes(), &bytes[..MAX_TRANSPORT_BYTES]);
    })
    .await;
}

#[tokio::test]
async fn oversized_line_is_refused_before_a_newline_or_eof_arrives() {
    within(async {
        let (input, mut output) = duplex(16 * 1024);
        let runner = stdio::attach(input, sink());
        let bytes = vec![b'x'; MAX_TRANSPORT_BYTES + 1];

        let (frame, written) = tokio::join!(runner.receive(), output.write_all(&bytes));
        written.unwrap();
        assert_eq!(frame.unwrap_err(), Error::FrameTooLarge);
        assert_eq!(runner.receive().await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn stdio_eof_does_not_deliver_a_line_without_its_terminator() {
    within(async {
        let (input, mut output) = duplex(128);
        let runner = stdio::attach(input, sink());
        output
            .write_all(&codec::encode(&confirmation(9)).unwrap())
            .await
            .unwrap();
        output.shutdown().await.unwrap();

        assert_eq!(runner.receive().await.unwrap_err(), Error::IncompleteLine);
        assert_eq!(runner.receive().await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn cancelled_receive_keeps_the_partial_line() {
    within(async {
        let (input, mut output) = duplex(32);
        let runner = stdio::attach(input, sink());
        let prefix = b"{\"type\":\"confirm\",\"streamId\":\"in";
        output.write_all(prefix).await.unwrap();
        {
            let receive = runner.receive();
            tokio::pin!(receive);
            assert_eq!(poll!(receive.as_mut()), Poll::Pending);
        }
        let message = confirmation(12);
        let bytes = codec::encode(&message).unwrap();
        let suffix = async {
            output.write_all(&bytes[prefix.len()..]).await.unwrap();
            output.write_all(b"\n").await.unwrap();
        };
        let (frame, ()) = tokio::join!(runner.receive(), suffix);
        assert_eq!(frame.unwrap().unwrap().decode().unwrap(), message);
    })
    .await;
}

#[tokio::test]
async fn cancelled_partial_write_keeps_later_frames_off_the_corrupted_stream() {
    within(async {
        let (output, mut host) = duplex(8);
        let runner = stdio::attach(empty(), output);
        let message = confirmation(13);
        {
            let send = runner.send(&message);
            tokio::pin!(send);
            assert_eq!(poll!(send.as_mut()), Poll::Pending);
            let mut prefix = [0; 8];
            host.read_exact(&mut prefix).await.unwrap();
            assert_eq!(&prefix, b"{\"type\":");
        }

        assert_eq!(
            runner.send(&message).await.unwrap_err(),
            Error::WriteUnusable
        );
    })
    .await;
}

async fn transfer(sender: &dyn Transport, receiver: &dyn Transport, message: &Message) {
    let (sent, frame) = tokio::join!(sender.send(message), receiver.receive());
    sent.unwrap();
    assert_eq!(&frame.unwrap().unwrap().decode().unwrap(), message);
}
