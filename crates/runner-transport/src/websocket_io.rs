//! WebSocket text framing and sanitized error conversion.

use async_trait::async_trait;
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};
use runner_protocol::codec::Message;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Mutex;
use tokio_websockets::upgrade;
use tokio_websockets::{self, WebSocketStream};

use crate::error::{Error, Operation};
use crate::frame::{Frame, Transport, encode};
use crate::writer::Writer;

type Sender<S> = SplitSink<WebSocketStream<S>, tokio_websockets::Message>;
type Receiver<S> = SplitStream<WebSocketStream<S>>;

pub(crate) struct WebSocketTransport<S> {
    reader: Mutex<Option<Receiver<S>>>,
    writer: Mutex<Writer<Sender<S>>>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> WebSocketTransport<S> {
    pub(crate) fn new(stream: WebSocketStream<S>) -> Self {
        let (writer, reader) = stream.split();
        Self {
            reader: Mutex::new(Some(reader)),
            writer: Mutex::new(Writer::new(writer)),
        }
    }
}

#[async_trait]
impl<S: AsyncRead + AsyncWrite + Send + Unpin> Transport for WebSocketTransport<S> {
    async fn send(&self, message: &Message) -> Result<(), Error> {
        let mut writer = self.writer.lock().await;
        let bytes = encode(message)?;
        let stream = writer.begin()?;
        if let Err(failure) = stream.send(tokio_websockets::Message::text(bytes)).await {
            return Err(error(Operation::Write, failure));
        }
        writer.complete();
        Ok(())
    }

    async fn receive(&self) -> Result<Option<Frame>, Error> {
        let mut reader = self.reader.lock().await;
        let Some(stream) = reader.as_mut() else {
            return Ok(None);
        };
        let result = loop {
            match stream.next().await {
                Some(Ok(message)) if message.is_text() => {
                    return Ok(Some(Frame::new(message.into_payload().to_vec())?));
                }
                Some(Ok(message)) if message.is_binary() => break Err(Error::ExpectedText),
                Some(Ok(_)) => {}
                Some(Err(failure)) => break Err(error(Operation::Read, failure)),
                None => break Ok(None),
            }
        };
        *reader = None;
        result
    }
}

pub(crate) fn error(operation: Operation, failure: tokio_websockets::Error) -> Error {
    match failure {
        tokio_websockets::Error::PayloadTooLong { .. } => Error::FrameTooLarge,
        tokio_websockets::Error::Io(error) => Error::Io {
            operation,
            kind: error.kind(),
        },
        tokio_websockets::Error::Upgrade(upgrade::Error::DidNotSwitchProtocols(status)) => {
            Error::UpgradeRefused { status }
        }
        _ => Error::WebSocket { operation },
    }
}
