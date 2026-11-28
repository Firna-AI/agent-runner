//! Mask command output as it arrives and retain the last 64 KiB of UTF-8.

use std::str;

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::filter::{Chunks, OutputFilter};

use super::wire::ToolError;

const STREAM_BYTES: usize = 65_536;
const READ_BYTES: usize = 8_192;
const UTF8_SUFFIX_BYTES: usize = 3;

#[derive(Default)]
pub(super) struct Tail {
    pub(super) text: String,
    pub(super) omitted: u64,
}

impl Tail {
    fn push(&mut self, text: &str) {
        self.text.push_str(text);
        let bytes = self
            .text
            .ceil_char_boundary(self.text.len().saturating_sub(STREAM_BYTES));
        self.text.drain(..bytes);
        self.omitted = self.omitted.saturating_add(bytes as u64);
    }
}

pub(super) async fn collect(
    mut reader: impl AsyncRead + Unpin,
    filter: &OutputFilter,
) -> Result<Tail, ToolError> {
    let mut raw = [0; READ_BYTES + UTF8_SUFFIX_BYTES];
    let mut kept = 0;
    let mut chunks = Chunks::default();
    let mut tail = Tail::default();
    loop {
        let read = reader
            .read(&mut raw[kept..kept + READ_BYTES])
            .await
            .or(Err(ToolError::RunFailed))?;
        let end = kept + read;
        let complete = if read == 0 {
            end
        } else {
            complete_utf8(&raw[..end])
        };
        let chunk = String::from_utf8_lossy(&raw[..complete]);
        let filtered = chunks
            .push(filter, &chunk, read == 0)
            .or(Err(ToolError::Unavailable))?;
        tail.push(&filtered);
        if read == 0 {
            return Ok(tail);
        }
        raw.copy_within(complete..end, 0);
        kept = end - complete;
    }
}

fn complete_utf8(bytes: &[u8]) -> usize {
    let invalid = bytes
        .utf8_chunks()
        .last()
        .map_or(&[][..], |last| last.invalid());
    if str::from_utf8(invalid)
        .err()
        .is_some_and(|error| error.error_len().is_none())
    {
        bytes.len() - invalid.len()
    } else {
        bytes.len()
    }
}
