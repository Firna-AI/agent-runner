//! Bound incoming bytes during the HTTP upgrade.

use std::io::{self, Cursor};
use std::pin::Pin;
use std::str;
use std::task::{Context, Poll};

use http::Uri;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader, ReadBuf, Take};

use crate::error::{Error, Operation};

pub(crate) const MAX_UPGRADE_BYTES: u64 = 32 * 1024;

pub(crate) struct UpgradeIo<S> {
    reader: Take<S>,
    prefix: Cursor<Vec<u8>>,
}

impl<S: AsyncRead + Unpin> UpgradeIo<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self {
            reader: stream.take(MAX_UPGRADE_BYTES),
            prefix: Cursor::new(Vec::new()),
        }
    }

    /// Validate and replay the HTTP request line for the upgrade parser.
    ///
    /// The WebSocket library assumes its HTTP parser always yields a valid URI.
    pub(crate) async fn server(stream: S) -> Result<Self, Error> {
        let mut reader = BufReader::new(Self::new(stream));
        let mut prefix = Vec::new();
        if let Err(error) = reader.read_until(b'\n', &mut prefix).await {
            return Err(Error::Io {
                operation: Operation::Upgrade,
                kind: error.kind(),
            });
        }
        let target = str::from_utf8(&prefix)
            .ok()
            .and_then(|line| line.strip_prefix("GET "))
            .and_then(|line| line.strip_suffix(" HTTP/1.1\r\n"));
        if !target.is_some_and(|target| !target.contains('#') && target.parse::<Uri>().is_ok()) {
            return Err(Error::InvalidUpgradeRequest);
        }
        prefix.extend_from_slice(reader.buffer());
        let mut stream = reader.into_inner();
        stream.prefix = Cursor::new(prefix);
        Ok(stream)
    }

    pub(crate) fn begin_frames(&mut self) {
        self.reader.set_limit(u64::MAX);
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
        if self.reader.limit() == 0 && buf.remaining() != 0 {
            return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
        }
        Pin::new(&mut self.reader).poll_read(context, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for UpgradeIo<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(self.reader.get_mut()).poll_write(context, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.reader.get_mut()).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.reader.get_mut()).poll_shutdown(context)
    }
}
