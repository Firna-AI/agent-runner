//! Agent choices and the command payloads for threads and turns.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::credentials::TurnCredential;
use crate::ids::{AttachmentId, CommandId, MessageId, NoticeId, ThreadId, TurnId};
use crate::sensitive::SensitiveString;

/// An agent program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    /// The Claude program.
    Claude,
    /// The Codex program.
    Codex,
}

/// A requested level of model effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    /// No explicit effort.
    None,
    /// Low effort.
    Low,
    /// Medium effort.
    Medium,
    /// High effort.
    High,
    /// Extra-high effort.
    Xhigh,
    /// Maximum effort.
    Max,
    /// Ultra effort.
    Ultra,
}

/// The model and settings chosen for an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentChoice {
    /// The agent program.
    pub agent: Agent,
    /// The model name for this agent.
    pub model: String,
    /// The requested effort.
    pub effort: Effort,
    /// Whether to ask for fast mode.
    pub fast: bool,
}

/// Text from a user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessage {
    /// The message identity.
    pub id: MessageId,
    /// The text given to the agent.
    pub text: String,
}

/// One app note for an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    /// The identity used for the read receipt.
    pub id: NoticeId,
    /// The text of the note.
    pub text: String,
}

/// The Git author and committer for the turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitAuthor {
    /// The author's name.
    pub name: String,
    /// The author's email.
    pub email: String,
}

impl CommitAuthor {
    /// Whether both fields can be used as a Git identity.
    pub fn is_valid(&self) -> bool {
        [&self.name, &self.email].into_iter().all(|field| {
            !field.chars().any(char::is_control)
                && !field
                    .trim_matches(|character: char| {
                        character.is_whitespace()
                            || matches!(
                                character,
                                '.' | ',' | ':' | ';' | '<' | '>' | '"' | '\\' | '\''
                            )
                    })
                    .is_empty()
        })
    }
}

/// Retain the presence of an invalid author so the runner can warn once.
fn decode_author<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<CommitAuthor>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(match value {
        Value::Null => None,
        Value::Object(_) => serde_json::from_value(value).ok().or_else(invalid_author),
        _ => invalid_author(),
    })
}

fn invalid_author() -> Option<CommitAuthor> {
    Some(CommitAuthor {
        name: String::new(),
        email: String::new(),
    })
}

/// One MCP server in the named map of a turn.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum McpServer {
    /// A local stdio server.
    Stdio {
        /// The command to start.
        command: String,
        /// Its command-line arguments.
        args: Vec<SensitiveString>,
        /// Its environment values.
        env: BTreeMap<String, SensitiveString>,
    },
    /// A server reached over HTTP.
    Http {
        /// Its URL.
        url: SensitiveString,
        /// Headers sent with requests.
        headers: BTreeMap<String, SensitiveString>,
    },
}

impl fmt::Debug for McpServer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Stdio { .. } => "McpServer::Stdio([redacted])",
            Self::Http { .. } => "McpServer::Http([redacted])",
        })
    }
}

/// Start a turn with its initial message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCommand {
    /// The command identity.
    pub command_id: CommandId,
    /// The thread that owns the turn.
    pub thread_id: ThreadId,
    /// The requested turn.
    pub turn_id: TurnId,
    /// The model and settings for the turn.
    pub choice: AgentChoice,
    /// The turn's first message.
    pub message: UserMessage,
    /// The gateway credential for the agent.
    pub credential: TurnCredential,
    /// Complete attached files, in order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<AttachmentId>>,
    /// The caller's agent instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// The commit author for the turn.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "decode_author"
    )]
    pub commit_author: Option<CommitAuthor>,
    /// The MCP servers by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<BTreeMap<String, McpServer>>,
    /// App notes given with the first message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notices: Option<Vec<Notice>>,
}

/// Add a message to a running turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageCommand {
    /// The command identity.
    pub command_id: CommandId,
    /// The thread that owns the turn.
    pub thread_id: ThreadId,
    /// The running turn.
    pub turn_id: TurnId,
    /// The message to add.
    pub message: UserMessage,
    /// Complete attached files, in order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<AttachmentId>>,
    /// App notes given with the message. Capability `messageNotices`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notices: Option<Vec<Notice>>,
}

/// Control a specific turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnControl {
    /// The command identity.
    pub command_id: CommandId,
    /// The thread that owns the turn.
    pub thread_id: ThreadId,
    /// The target turn.
    pub turn_id: TurnId,
}

/// Change the choice of the running turn of a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsCommand {
    /// The command identity.
    pub command_id: CommandId,
    /// The thread whose choice changes.
    pub thread_id: ThreadId,
    /// The new model and settings.
    pub choice: AgentChoice,
}

/// Give app notes to a running turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeCommand {
    /// The command identity.
    pub command_id: CommandId,
    /// The thread that owns the turn.
    pub thread_id: ThreadId,
    /// The running turn.
    pub turn_id: TurnId,
    /// The notes, in delivery order.
    pub notices: Vec<Notice>,
}
