//! A stdio host acknowledges a complete line while its flush is pending.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use runner_core::Services;
use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::Command;
use runner_core::transport::stdio;
use tokio::io::{AsyncWrite, DuplexStream, WriteHalf, duplex, split};
use tokio::sync::oneshot;

use crate::support::{Host, bounded, read, stats, welcome};

use super::support::{confirm, watched_disk};

struct DelayedFlush {
    output: WriteHalf<DuplexStream>,
    lines: usize,
    first_event: Option<oneshot::Receiver<()>>,
}

impl AsyncWrite for DelayedFlush {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = ready!(Pin::new(&mut self.output).poll_write(cx, bytes))?;
        if bytes[..written].ends_with(b"\n") {
            self.lines += 1;
        }
        Poll::Ready(Ok(written))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.lines == 2
            && let Some(release) = &mut self.first_event
        {
            ready!(Pin::new(release).poll(cx)).or(Err(io::ErrorKind::BrokenPipe))?;
            self.first_event = None;
        }
        Pin::new(&mut self.output).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.output).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn stdio_accepts_an_early_confirmation_while_the_first_event_flushes() {
    let (disk, mut saved) = watched_disk();
    let host = Host::spawn(disk, Services::default());
    let (runner, backend) = duplex(8192);
    let (runner_input, runner_output) = split(runner);
    let (backend_input, backend_output) = split(backend);
    let (release, first_event) = oneshot::channel();
    host.attach(
        stdio::attach(
            runner_input,
            DelayedFlush {
                output: runner_output,
                lines: 0,
                first_event: Some(first_event),
            },
        ),
        true,
    );
    let backend = stdio::attach(backend_input, backend_output);
    let Some(Message::Hello(hello)) = read(&*backend).await else {
        panic!("expected hello");
    };
    backend.send(&welcome(&hello, 0)).await.unwrap();
    assert!(matches!(read(&*backend).await, Some(Message::Event(event))
        if event.header.event_number.get() == 1));

    backend.send(&confirm(&hello.stream_id, 1)).await.unwrap();
    backend
        .send(&Message::Command(Command::Builtin(stats(
            "during-stdio-flush",
        ))))
        .await
        .unwrap();
    let position = bounded(async {
        tokio::select! {
            position = saved.wait_for(|state| state.last_event >= 4) => position.ok().map(|position| *position),
            _ = backend.receive() => None,
        }
    }).await;
    assert_eq!(
        position.map(|state| state.confirmed),
        Some(0),
        "the stats request must reach the journal while the first event still flushes"
    );
    release.send(()).unwrap();
    for number in 2..=4 {
        assert!(matches!(read(&*backend).await, Some(Message::Event(event))
            if event.header.event_number.get() == number));
    }
    assert_eq!(
        bounded(saved.wait_for(|state| state.confirmed > 0))
            .await
            .unwrap()
            .confirmed,
        1
    );
    host.shutdown().await;
}
