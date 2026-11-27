//! Transport errors that omit peer data and credentials.

use std::fmt;
use std::io::ErrorKind;

use runner_protocol::error;
use runner_protocol::limits::MAX_TRANSPORT_BYTES;
use thiserror::Error;

/// The transport operation that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// Read the runner token file.
    TokenFile,
    /// Connect to the peer.
    Connect,
    /// Upgrade an HTTP connection to WebSocket.
    Upgrade,
    /// Read the next frame.
    Read,
    /// Write and flush a frame.
    Write,
}

impl fmt::Display for Operation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::TokenFile => "read token file",
            Self::Connect => "connect",
            Self::Upgrade => "upgrade",
            Self::Read => "read",
            Self::Write => "write",
        })
    }
}

/// An error opening a transport, framing a message, or using the protocol codec.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum Error {
    /// The address is not a supported WebSocket URL.
    #[error("[runner-transport] invalid WebSocket URL")]
    InvalidWebSocketUrl,
    /// The peer sent an invalid HTTP upgrade request line.
    #[error("[runner-transport] invalid WebSocket upgrade request")]
    InvalidUpgradeRequest,
    /// An unencrypted WebSocket URL did not name a loopback host.
    #[error("[runner-transport] ws requires a loopback host")]
    NonLoopbackWebSocket,
    /// The client could not configure Rustls with its system trust roots.
    #[error("[runner-transport] could not configure WebSocket TLS")]
    TlsConfiguration,
    /// The request did not present a bearer credential.
    #[error("[runner-transport] missing bearer token")]
    MissingBearerToken,
    /// The local or received bearer credential was malformed.
    #[error("[runner-transport] invalid bearer token")]
    InvalidBearerToken,
    /// An I/O operation failed.
    #[error("[runner-transport] {operation} failed ({kind:?})")]
    Io {
        /// The failed operation.
        operation: Operation,
        /// The operating system error category.
        kind: ErrorKind,
    },
    /// A WebSocket operation failed.
    #[error("[runner-transport] WebSocket {operation} failed")]
    WebSocket {
        /// The failed operation.
        operation: Operation,
    },
    /// A server returned an HTTP response in place of a WebSocket upgrade.
    #[error("[runner-transport] WebSocket upgrade refused with HTTP {status}")]
    UpgradeRefused {
        /// The peer's HTTP status code.
        status: u16,
    },
    /// An incoming frame exceeded the transport payload limit.
    #[error("[runner-transport] frame exceeds {MAX_TRANSPORT_BYTES} bytes")]
    FrameTooLarge,
    /// A peer sent a WebSocket binary message.
    #[error("[runner-transport] expected a WebSocket text message")]
    ExpectedText,
    /// A line stream ended before the next frame's newline.
    #[error("[runner-transport] line ended before its newline")]
    IncompleteLine,
    /// A previous send failed or was interrupted during a write.
    #[error("[runner-transport] transport writer is unusable")]
    WriteUnusable,
    /// The protocol codec rejected a message.
    #[error("[runner-transport] {source}")]
    Protocol {
        /// The protocol error, with any untrusted values omitted from formatting.
        source: error::Error,
    },
}
