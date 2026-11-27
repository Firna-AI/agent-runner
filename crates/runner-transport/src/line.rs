//! Bounded newline framing shared by stdio and Unix sockets.

use std::mem;

use async_trait::async_trait;
use runner_protocol::codec::Message;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

use crate::error::{Error, Operation};
use crate::frame::{Frame, Transport, encode};
use crate::writer::Writer;

type Input = Box<dyn AsyncRead + Send + Unpin>;
type Output = Box<dyn AsyncWrite + Send + Unpin>;

pub(crate) struct LineTransport {
    reader: Mutex<LineReader>,
    writer: Mutex<Writer<Output>>,
}

impl LineTransport {
    pub(crate) fn new(input: Input, output: Output) -> Self {
        Self {
            reader: Mutex::new(LineReader {
                input: BufReader::new(input),
                pending: Vec::new(),
                finished: false,
            }),
            writer: Mutex::new(Writer::new(output)),
        }
    }
}

#[async_trait]
impl Transport for LineTransport {
    async fn send(&self, message: &Message) -> Result<(), Error> {
        let mut writer = self.writer.lock().await;
        let mut bytes = encode(message)?;
        bytes.push(b'\n');
        let stream = writer.begin()?;

        if let Err(error) = stream.write_all(&bytes).await {
            return Err(Error::Io {
                operation: Operation::Write,
                kind: error.kind(),
            });
        }
        if let Err(error) = stream.flush().await {
            return Err(Error::Io {
                operation: Operation::Write,
                kind: error.kind(),
            });
        }
        writer.complete();
        Ok(())
    }

    async fn receive(&self) -> Result<Option<Frame>, Error> {
        self.reader.lock().await.receive().await
    }
}

struct LineReader {
    input: BufReader<Input>,
    pending: Vec<u8>,
    finished: bool,
}

impl LineReader {
    async fn receive(&mut self) -> Result<Option<Frame>, Error> {
        if self.finished {
            return Ok(None);
        }
        loop {
            let buffered = match self.input.fill_buf().await {
                Ok(bytes) => bytes,
                Err(error) => {
                    return self.finish(Err(Error::Io {
                        operation: Operation::Read,
                        kind: error.kind(),
                    }));
                }
            };
            if buffered.is_empty() {
                let result = if self.pending.is_empty() {
                    Ok(None)
                } else {
                    Err(Error::IncompleteLine)
                };
                return self.finish(result);
            }

            let newline = buffered.iter().position(|&byte| byte == b'\n');
            let frame_bytes = newline.unwrap_or(buffered.len());
            if let Err(error) = Frame::check_size(self.pending.len() + frame_bytes) {
                return self.finish(Err(error));
            }
            self.pending.extend_from_slice(&buffered[..frame_bytes]);
            self.input
                .consume(frame_bytes + usize::from(newline.is_some()));
            if newline.is_some() {
                return Ok(Some(Frame::new(mem::take(&mut self.pending))?));
            }
        }
    }

    fn finish(&mut self, result: Result<Option<Frame>, Error>) -> Result<Option<Frame>, Error> {
        self.finished = true;
        self.pending = Vec::new();
        result
    }
}
