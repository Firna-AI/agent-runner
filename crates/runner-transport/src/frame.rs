//! Bounded protocol frames and the shared transport interface.

use std::fmt;

use async_trait::async_trait;
use runner_protocol::codec::{self, Message};
use runner_protocol::limits::MAX_TRANSPORT_BYTES;

use crate::error::Error;

/// One complete transport payload before decoding or refusal.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame(Vec<u8>);

impl Frame {
    /// Wrap a complete payload within the transport byte limit.
    pub fn new(bytes: Vec<u8>) -> Result<Self, Error> {
        Self::check_size(bytes.len())?;
        Ok(Self(bytes))
    }

    /// Borrow the original payload, excluding transport delimiters.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Decode the payload and apply the protocol's message-specific limits.
    pub fn decode(&self) -> Result<Message, Error> {
        match codec::decode(self.as_bytes()) {
            Ok(message) => Ok(message),
            Err(source) => Err(Error::Protocol { source }),
        }
    }

    pub(crate) fn check_size(size: usize) -> Result<(), Error> {
        if size > MAX_TRANSPORT_BYTES {
            Err(Error::FrameTooLarge)
        } else {
            Ok(())
        }
    }
}

impl fmt::Debug for Frame {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Frame")
            .field("bytes", &self.0.len())
            .finish()
    }
}

/// A bidirectional connection for the runner protocol.
///
/// The reader and writer can make progress concurrently. A framing or write
/// failure ends that side of the connection. Close the connection by dropping
/// its last owner.
#[async_trait]
pub trait Transport: Send + Sync {
    /// Encode and send one protocol message and flush it to the peer.
    ///
    /// If a send is cancelled after writing starts, replace the connection
    /// before trying again.
    async fn send(&self, message: &Message) -> Result<(), Error>;

    /// Read one complete frame, or return `None` at the end of the stream.
    ///
    /// Frames retain undecoded payloads so callers can handle protocol refusals.
    /// A cancelled receive leaves any partial frame available for the next call.
    async fn receive(&self) -> Result<Option<Frame>, Error>;
}

pub(crate) fn encode(message: &Message) -> Result<Vec<u8>, Error> {
    match codec::encode(message) {
        Ok(bytes) => Ok(bytes),
        Err(source) => Err(Error::Protocol { source }),
    }
}
