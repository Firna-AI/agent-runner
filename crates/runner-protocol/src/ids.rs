//! Validated string IDs used by commands, events, and reports.

use serde::{Deserialize, Serialize};

use crate::error::Error;

macro_rules! wire_id {
    ($(#[$meta:meta])* $name:ident, $kind:literal, $validate:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            /// Create an ID that meets its wire constraints.
            pub fn new(value: impl Into<String>) -> Result<Self, Error> {
                Self::try_from(value.into())
            }

            /// Borrow the ID as it appears on the wire.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = Error;

            fn try_from(value: String) -> Result<Self, Error> {
                if $validate(&value) {
                    Ok(Self(value))
                } else {
                    Err(Error::InvalidId { kind: $kind })
                }
            }
        }
    };
}

fn nonempty(value: &str) -> bool {
    !value.is_empty()
}

fn valid_root(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn valid_name(value: &str) -> bool {
    nonempty(value)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_secret_name(value: &str) -> bool {
    value
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

wire_id!(
    /// Identity of the configured runner.
    RunnerId, "runner ID", nonempty
);
wire_id!(
    /// Identity of a numbered event stream.
    StreamId, "stream ID", nonempty
);
wire_id!(
    /// Identity of one runner process start.
    ProcessStartId, "process start ID", nonempty
);
wire_id!(
    /// Identity of an agent conversation.
    ThreadId, "thread ID", nonempty
);
wire_id!(
    /// Identity of one turn of a thread.
    TurnId, "turn ID", nonempty
);
wire_id!(
    /// Backend command identity retained across retries.
    CommandId, "command ID", nonempty
);
wire_id!(
    /// Identity of a user or assistant message.
    MessageId, "message ID", nonempty
);
wire_id!(
    /// Identity of an app note.
    NoticeId, "notice ID", nonempty
);
wire_id!(
    /// Identity of a tool update within a turn.
    ToolId, "tool ID", nonempty
);
wire_id!(
    /// Identity of a request to run a command with secrets.
    RequestId, "secret request ID", nonempty
);
wire_id!(
    /// Identity of a backend tool invocation.
    CallId, "tool call ID", nonempty
);
wire_id!(
    /// Identity of a configured file root.
    RootId, "root ID", valid_root
);
wire_id!(
    /// Identity of an attachment within a thread.
    AttachmentId, "attachment ID", valid_name
);
wire_id!(
    /// The public account ID of a login.
    AccountId, "account ID", nonempty
);
wire_id!(
    /// The public user ID of a login.
    UserId, "user ID", nonempty
);
wire_id!(
    /// A backend tool name.
    BackendToolName, "backend tool name", valid_name
);
wire_id!(
    /// A secret name that can also serve as an environment variable name.
    SecretName, "secret name", valid_secret_name
);
wire_id!(
    /// An open set of stable diagnostic codes.
    DiagnosticCode, "diagnostic code", nonempty
);
