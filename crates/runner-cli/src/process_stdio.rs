//! Inherited stdio whose pipe or socket writes complete with the frame send.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::{fs::FileTypeExt, net};

use runner_transport::{Transport, stdio};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{UnixStream, unix::pipe};

type Input = Box<dyn AsyncRead + Send + Unpin>;
type Output = Box<dyn AsyncWrite + Send + Unpin>;

/// Attach the JSON-line transport to the inherited standard streams.
pub(crate) fn attach() -> Box<dyn Transport> {
    let input = stdin(io::stdin().as_fd()).unwrap_or_else(|_| Box::new(tokio::io::stdin()));
    let output = stdout(io::stdout().as_fd()).unwrap_or_else(|_| Box::new(tokio::io::stdout()));
    stdio::attach(input, output)
}

fn stdin(fd: BorrowedFd<'_>) -> io::Result<Input> {
    let file = File::from(fd.try_clone_to_owned()?);
    let kind = file.metadata()?.file_type();
    if kind.is_fifo() {
        Ok(Box::new(pipe::Receiver::from_file(file)?))
    } else if kind.is_socket() {
        Ok(Box::new(socket(file)?))
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

fn stdout(fd: BorrowedFd<'_>) -> io::Result<Output> {
    let file = File::from(fd.try_clone_to_owned()?);
    let kind = file.metadata()?.file_type();
    if kind.is_fifo() {
        Ok(Box::new(pipe::Sender::from_file(file)?))
    } else if kind.is_socket() {
        Ok(Box::new(socket(file)?))
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

fn socket(file: File) -> io::Result<UnixStream> {
    let stream = net::UnixStream::from(OwnedFd::from(file));
    stream.set_nonblocking(true)?;
    UnixStream::from_std(stream)
}
