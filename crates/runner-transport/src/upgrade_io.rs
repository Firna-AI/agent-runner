//! Bound HTTP upgrade reads and carry buffered bytes into WebSocket framing.

use std::io::{self, Cursor, ErrorKind};
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf,
};

use crate::error::{Error, Operation};

pub(crate) const MAX_UPGRADE_BYTES: u64 = 32 * 1024;

/// The connection and any frame bytes read with the HTTP headers.
pub(crate) struct UpgradeIo<S> {
    stream: S,
    prefix: Cursor<Vec<u8>>,
}

/// Read through the blank line that terminates the HTTP headers.
pub(crate) async fn read_head<S: AsyncRead + Unpin>(
    stream: S,
) -> Result<(UpgradeIo<S>, Vec<u8>), Error> {
    let mut reader = BufReader::new(stream.take(MAX_UPGRADE_BYTES));
    let mut head = Vec::new();
    let mut started = false;
    loop {
        let line_start = head.len();
        match reader.read_until(b'\n', &mut head).await {
            Ok(0) if reader.get_ref().limit() == 0 => return Err(io_error(ErrorKind::InvalidData)),
            Ok(0) => return Err(io_error(ErrorKind::UnexpectedEof)),
            Ok(_) => {}
            Err(error) => return Err(io_error(error.kind())),
        }
        if matches!(&head[line_start..], b"\r\n" | b"\n") {
            if started {
                break;
            }
        } else {
            started = true;
        }
    }

    let prefix = Cursor::new(reader.buffer().to_vec());
    let stream = reader.into_inner().into_inner();
    Ok((UpgradeIo { stream, prefix }, head))
}

/// Write and flush an HTTP upgrade request or response.
pub(crate) async fn write_head(
    stream: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
) -> Result<(), Error> {
    if let Err(error) = stream.write_all(bytes).await {
        return Err(io_error(error.kind()));
    }
    match stream.flush().await {
        Ok(()) => Ok(()),
        Err(error) => Err(io_error(error.kind())),
    }
}

/// Convert an upgrade I/O error without retaining peer data.
pub(crate) fn io_error(kind: ErrorKind) -> Error {
    Error::Io {
        operation: Operation::Upgrade,
        kind,
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for UpgradeIo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.prefix.position() < self.prefix.get_ref().len() as u64 {
            return Pin::new(&mut self.prefix).poll_read(context, buf);
        }
        Pin::new(&mut self.stream).poll_read(context, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for UpgradeIo<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(context, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}
