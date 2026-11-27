//! Newline-framed runner connections over Unix sockets.

use std::path::Path;

use tokio::net::UnixStream;

use crate::error::{Error, Operation};
use crate::frame::Transport;
use crate::line::LineTransport;

/// Dial a Unix socket that the backend owns.
pub async fn connect(path: &Path) -> Result<Box<dyn Transport>, Error> {
    match UnixStream::connect(path).await {
        Ok(stream) => Ok(from_stream(stream)),
        Err(error) => Err(Error::Io {
            operation: Operation::Connect,
            kind: error.kind(),
        }),
    }
}

/// Attach a transport to an open Unix socket.
pub fn from_stream(stream: UnixStream) -> Box<dyn Transport> {
    let (input, output) = stream.into_split();
    Box::new(LineTransport::new(Box::new(input), Box::new(output)))
}
