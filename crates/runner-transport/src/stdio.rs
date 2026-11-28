//! Newline-framed runner connections over inherited pipes.

use std::fs::File;
use std::io::{self, Stdout, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::{fs::FileTypeExt, net};
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, stdin};
use tokio::net::{UnixStream, unix::pipe};
use tokio::runtime::Handle;

use crate::frame::Transport;
use crate::line::LineTransport;

type Output = Box<dyn AsyncWrite + Send + Unpin>;

/// Attach a transport to explicit input and output pipes.
pub fn attach(
    input: impl AsyncRead + Send + Unpin + 'static,
    output: impl AsyncWrite + Send + Unpin + 'static,
) -> Box<dyn Transport> {
    Box::new(LineTransport::new(Box::new(input), Box::new(output)))
}

/// Use the process's standard input and standard output.
///
/// Keep diagnostic output on standard error. Shut down the runner when
/// the host closes standard input.
///
/// Inside a Tokio runtime, pipes and sockets use its I/O driver. Other
/// stdout writes and flushes run inline with the send and can block its poll.
///
/// # Panics
///
/// Registering piped or socket stdout inside a Tokio runtime requires I/O
/// to be enabled on that runtime.
pub fn process() -> Box<dyn Transport> {
    let stdout = io::stdout();
    let output = pipe_or_socket(stdout.as_fd()).unwrap_or_else(|| Box::new(DirectStdout(stdout)));
    Box::new(LineTransport::new(Box::new(stdin()), output))
}

fn pipe_or_socket(fd: BorrowedFd<'_>) -> Option<Output> {
    Handle::try_current().ok()?;
    let file = File::from(fd.try_clone_to_owned().ok()?);
    let kind = file.metadata().ok()?.file_type();
    if kind.is_fifo() {
        Some(Box::new(pipe::Sender::from_file(file).ok()?))
    } else if kind.is_socket() {
        let stream = net::UnixStream::from(OwnedFd::from(file));
        stream.set_nonblocking(true).ok()?;
        Some(Box::new(UnixStream::from_std(stream).ok()?))
    } else {
        None
    }
}

/// Complete writes and flushes without queuing them on a blocking worker.
struct DirectStdout(Stdout);

impl AsyncWrite for DirectStdout {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(self.0.write(bytes))
    }

    fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.0.flush())
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(context)
    }
}
