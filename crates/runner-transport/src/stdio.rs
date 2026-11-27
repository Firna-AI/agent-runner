//! Newline-framed runner connections over inherited pipes.

use tokio::io::{self, AsyncRead, AsyncWrite};

use crate::frame::Transport;
use crate::line::LineTransport;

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
pub fn process() -> Box<dyn Transport> {
    attach(io::stdin(), io::stdout())
}
