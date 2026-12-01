//! Tools defined by the backend and relayed through the runner.

use serde::{Deserialize, Deserializer, Serialize, de::IgnoredAny};

use crate::ids::{BackendToolName, CallId, CommandId, ThreadId, TurnId};
use crate::sensitive::JsonObject;

/// A tool listed by the backend in a welcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendTool {
    /// The tool's callable name.
    pub name: BackendToolName,
    /// The description shown to the agent.
    pub description: String,
    /// The tool's JSON Schema object.
    pub input_schema: JsonObject,
}

/// An independently decoded tool entry in a received welcome.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum BackendToolOffer {
    /// A usable tool definition.
    Valid(BackendTool),
    /// An invalid entry with no retained data.
    Invalid(#[serde(deserialize_with = "discard")] ()),
}

fn discard<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    IgnoredAny::deserialize(deserializer)?;
    Ok(())
}

/// A backend tool invocation from a running turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    /// The invocation identity.
    pub call_id: CallId,
    /// The thread that made the call.
    pub thread_id: ThreadId,
    /// The turn that made the call.
    pub turn_id: TurnId,
    /// The backend tool name.
    pub name: BackendToolName,
    /// The arguments supplied by the agent.
    pub input: JsonObject,
}

/// The backend's answer to a tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    /// The command identity.
    pub command_id: CommandId,
    /// The invocation being answered.
    pub call_id: CallId,
    /// The result text.
    pub text: String,
    /// Whether the tool returned an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}
