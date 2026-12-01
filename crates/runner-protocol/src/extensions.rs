//! Opaque fields on negotiated extension commands and events.

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::ids::CommandId;
use crate::sensitive::JsonObject;

/// An extension's name during negotiation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ExtensionName(String);

impl ExtensionName {
    /// Validate a name that can be used as one message type segment.
    pub fn new(value: impl Into<String>) -> Result<Self, Error> {
        Self::try_from(value.into())
    }

    /// Borrow the negotiated name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ExtensionName {
    type Error = Error;

    fn try_from(value: String) -> Result<Self, Error> {
        if valid_segment(&value) {
            Ok(Self(value))
        } else {
            Err(Error::InvalidId {
                kind: "extension name",
            })
        }
    }
}

/// A discriminator in the `ext.<extension>.<message>` namespace.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ExtensionType(String);

impl ExtensionType {
    /// Validate a complete extension message type.
    pub fn new(value: impl Into<String>) -> Result<Self, Error> {
        Self::try_from(value.into())
    }

    /// Borrow the full wire type.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Borrow the extension name used during negotiation.
    pub fn extension_name(&self) -> &str {
        self.0.split('.').nth(1).unwrap_or_default()
    }

    pub(crate) fn recognizes(value: &str) -> bool {
        let Some((name, message)) = value
            .strip_prefix("ext.")
            .and_then(|value| value.split_once('.'))
        else {
            return false;
        };
        valid_segment(name) && message.split('.').all(valid_segment)
    }
}

impl TryFrom<String> for ExtensionType {
    type Error = Error;

    fn try_from(value: String) -> Result<Self, Error> {
        if Self::recognizes(&value) {
            Ok(Self(value))
        } else {
            Err(Error::InvalidExtensionType)
        }
    }
}

fn valid_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// An adopter-defined command with the common command identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionCommand {
    /// The adopter's command type.
    #[serde(rename = "type")]
    pub message_type: ExtensionType,
    /// The command identity.
    pub command_id: CommandId,
    #[serde(flatten)]
    fields: JsonObject,
}

impl ExtensionCommand {
    /// Build a command with opaque top-level fields owned by its extension.
    pub fn new(
        message_type: ExtensionType,
        command_id: CommandId,
        fields: JsonObject,
    ) -> Result<Self, Error> {
        if fields.fields().contains_key("type") || fields.fields().contains_key("commandId") {
            return Err(Error::ReservedExtensionField);
        }
        Ok(Self {
            message_type,
            command_id,
            fields,
        })
    }

    /// Borrow the extension-specific fields.
    pub fn fields(&self) -> &JsonObject {
        &self.fields
    }
}

/// An adopter-defined event carried in the numbered outbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionEvent {
    /// The adopter's event type.
    #[serde(rename = "type")]
    pub message_type: ExtensionType,
    #[serde(flatten)]
    fields: JsonObject,
}

impl ExtensionEvent {
    /// Build an event with opaque top-level fields owned by its extension.
    pub fn new(message_type: ExtensionType, fields: JsonObject) -> Result<Self, Error> {
        if fields.fields().contains_key("type") {
            return Err(Error::ReservedExtensionField);
        }
        Ok(Self {
            message_type,
            fields,
        })
    }

    /// Borrow the extension-specific fields.
    pub fn fields(&self) -> &JsonObject {
        &self.fields
    }
}
