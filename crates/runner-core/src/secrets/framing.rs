//! Bounded newline framing for the local socket and MCP stdio.

use runner_protocol::limits::MAX_TRANSPORT_BYTES;
use serde::Serialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use super::mcp::McpError;

pub(super) async fn read_frame(
    input: &mut (dyn AsyncBufRead + Unpin + Send),
    frame: &mut Vec<u8>,
) -> Result<bool, McpError> {
    loop {
        let bytes = input.fill_buf().await.or(Err(McpError::Io))?;
        if bytes.is_empty() {
            return if frame.is_empty() {
                Ok(false)
            } else {
                Err(McpError::Frame)
            };
        }
        let newline = bytes.iter().position(|&byte| byte == b'\n');
        let end = newline.unwrap_or(bytes.len());
        if frame.len() + end > MAX_TRANSPORT_BYTES {
            return Err(McpError::Frame);
        }
        frame.extend_from_slice(&bytes[..end]);
        input.consume(end + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(true);
        }
    }
}

pub(super) async fn write_frame(
    output: &mut (dyn AsyncWrite + Unpin + Send),
    message: &impl Serialize,
) -> Result<(), McpError> {
    let mut frame = serde_json::to_vec(message).or(Err(McpError::Frame))?;
    if frame.len() > MAX_TRANSPORT_BYTES {
        return Err(McpError::Frame);
    }
    frame.push(b'\n');
    output.write_all(&frame).await.or(Err(McpError::Io))?;
    output.flush().await.or(Err(McpError::Io))
}
