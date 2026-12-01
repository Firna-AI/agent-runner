//! Errors from the protocol codec and wire value validation.

use std::fmt;

use thiserror::Error;

/// The class of data subject to a wire size limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeKind {
    /// A complete transport message.
    Transport,
    /// A backend command.
    Command,
    /// A numbered event envelope.
    Event,
    /// The payload of a file report event.
    FileEvent,
    /// The payload of a ports or skills report event.
    OptionalReport,
    /// The unescaped UTF-8 bytes of a tool detail.
    ToolDetail,
}

impl fmt::Display for SizeKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Transport => "transport message",
            Self::Command => "command",
            Self::Event => "event envelope",
            Self::FileEvent => "file report event",
            Self::OptionalReport => "optional report event",
            Self::ToolDetail => "tool detail",
        })
    }
}

/// A malformed message or a value that exceeds a protocol limit.
#[derive(Error, PartialEq, Eq)]
pub enum Error {
    /// A size limit was exceeded.
    #[error("[runner-protocol] {kind} has {size} bytes. The limit is {limit}.")]
    TooLarge {
        /// The limit that was exceeded.
        kind: SizeKind,
        /// The measured bytes.
        size: usize,
        /// The permitted bytes.
        limit: usize,
    },
    /// The transport message contains invalid UTF-8.
    #[error("[runner-protocol] message is not UTF-8 at byte {offset}")]
    InvalidUtf8 {
        /// The offset at which the bytes cease to be valid UTF-8.
        offset: usize,
    },
    /// A message or event was not a JSON object.
    #[error("[runner-protocol] expected a JSON object")]
    ExpectedObject,
    /// Serde could not decode the JSON or its wire fields.
    #[error("[runner-protocol] invalid wire JSON at line {line}, column {column}")]
    InvalidJson {
        /// The JSON parser's line number.
        line: usize,
        /// The JSON parser's column number.
        column: usize,
    },
    /// A discriminator has no definition in this protocol.
    #[error("[runner-protocol] unknown message type")]
    UnknownType {
        /// The received discriminator. Access this explicitly to classify the failure.
        type_name: String,
    },
    /// An envelope did not contain its event.
    #[error("[runner-protocol] event envelope is missing its event object")]
    MissingEvent,
    /// A wire value could not be serialized.
    #[error("[runner-protocol] could not encode wire JSON")]
    Encode,
    /// Detail or part metadata violated the tool update shape.
    #[error("[runner-protocol] invalid tool detail or part metadata")]
    InvalidToolDetail,
    /// An ID or name did not meet its wire constraints.
    #[error("[runner-protocol] invalid {kind}")]
    InvalidId {
        /// The kind of ID or name.
        kind: &'static str,
    },
    /// A number was outside its valid range.
    #[error("[runner-protocol] {kind} is outside its valid range")]
    InvalidNumber {
        /// The kind of number that was invalid.
        kind: &'static str,
    },
    /// A command budget grant contained no additional slots.
    #[error("[runner-protocol] empty command budget grant")]
    EmptyCommandBudget,
    /// An extension type did not have the required prefix and segments.
    #[error("[runner-protocol] invalid extension message type")]
    InvalidExtensionType,
    /// Extension fields contained a protocol-owned field.
    #[error("[runner-protocol] extension fields include a reserved key")]
    ReservedExtensionField,
}

impl fmt::Debug for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A peer can place arbitrary data in the discriminator.
        fmt::Display::fmt(self, formatter)
    }
}
