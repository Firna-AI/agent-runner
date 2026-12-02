//! Read model events from server-sent event frames.

use runner_protocol::turns::Agent;

use super::fields::Value;
use super::json::JsonReader;

const DATA: &[u8] = b"data";

/// An SSE reader that retains only field recognition and one JSON reader.
pub(super) struct SseReader {
    agent: Agent,
    line: Line,
    after_cr: bool,
    has_data: bool,
    json: JsonReader,
}

enum Line {
    /// Number of bytes matched from the name of the data field.
    Name(usize),
    FirstValueByte,
    Data,
    Skip,
}

impl SseReader {
    /// Start reading an event stream.
    pub(super) fn new(agent: Agent) -> Self {
        Self {
            agent,
            line: Line::Name(0),
            after_cr: false,
            has_data: false,
            json: JsonReader::new(agent),
        }
    }

    /// Consume a slice and deliver each event terminated by an empty line.
    pub(super) fn feed(&mut self, bytes: &[u8], mut event: impl FnMut(Value)) {
        for &byte in bytes {
            if std::mem::take(&mut self.after_cr) && byte == b'\n' {
                continue;
            }
            match byte {
                b'\r' | b'\n' => {
                    self.after_cr = byte == b'\r';
                    if let Some(value) = self.end_line() {
                        event(value);
                    }
                }
                _ => self.read_byte(byte),
            }
        }
    }

    /// Recover the data from an event still waiting for its blank line.
    pub(super) fn finish(self) -> Option<Value> {
        self.has_data.then(|| self.json.finish())
    }

    fn read_byte(&mut self, byte: u8) {
        self.line = match self.line {
            Line::Name(matched) if DATA.get(matched) == Some(&byte) => Line::Name(matched + 1),
            Line::Name(matched) if matched == DATA.len() && byte == b':' => {
                self.start_data();
                Line::FirstValueByte
            }
            Line::Name(_) | Line::Skip => Line::Skip,
            Line::FirstValueByte if byte == b' ' => Line::Data,
            Line::FirstValueByte | Line::Data => {
                self.json.feed(&[byte]);
                Line::Data
            }
        };
    }

    fn end_line(&mut self) -> Option<Value> {
        match std::mem::replace(&mut self.line, Line::Name(0)) {
            Line::Name(0) if std::mem::take(&mut self.has_data) => {
                let json = std::mem::replace(&mut self.json, JsonReader::new(self.agent));
                Some(json.finish())
            }
            Line::Name(matched) if matched == DATA.len() => {
                self.start_data();
                None
            }
            _ => None,
        }
    }

    fn start_data(&mut self) {
        if self.has_data {
            self.json.feed(b"\n");
        }
        self.has_data = true;
    }
}

#[cfg(test)]
#[path = "_tests_/sse_tests.rs"]
mod sse_tests;
