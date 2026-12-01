//! Listening-port reports, skill reports, and skill reads.

use serde::{Deserialize, Serialize};

use crate::ids::{CommandId, RootId};
use crate::turns::Agent;
use crate::wire::{Count, False, True};

/// A listening process's working folder in a root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortFolder {
    /// The root that contains the folder.
    pub root_id: RootId,
    /// The relative path, empty for the root itself.
    pub path: String,
}

/// One listening TCP port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListeningPort {
    /// The TCP port number.
    pub port: u16,
    /// The process label, or null.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub name: Option<String>,
    /// The working folder, or null when outside the roots.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub folder: Option<PortFolder>,
}

/// The full listening-port report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortsUpdated {
    /// The refresh request this report answers, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_command_id: Option<CommandId>,
    /// The current listening ports in port order.
    pub ports: Vec<ListeningPort>,
}

/// A skill visible to one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    /// The skill name.
    pub name: String,
    /// The skill description.
    pub description: String,
    /// Whether only the user can invoke the skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_only: Option<bool>,
}

/// The full skill report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillsUpdated {
    /// The refresh request this report answers, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_command_id: Option<CommandId>,
    /// The skills visible to Claude.
    pub claude: Vec<Skill>,
    /// The skills visible to Codex.
    pub codex: Vec<Skill>,
}

/// A request for one skill's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRead {
    /// The command identity.
    pub command_id: CommandId,
    /// The agent whose skill is requested.
    pub agent: Agent,
    /// A skill name from the report.
    pub name: String,
    /// The maximum bytes requested.
    pub max_bytes: Count,
}

/// The reason a skill read failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkillErrorCode {
    /// The skill does not exist.
    #[serde(rename = "skill_not_found")]
    NotFound,
    /// The skill exceeds the byte limit.
    #[serde(rename = "skill_too_large")]
    TooLarge,
    /// The skill cannot be read.
    #[serde(rename = "skill_unavailable")]
    Unavailable,
}

/// An error reading a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillError {
    /// The reason for the failure.
    pub code: SkillErrorCode,
    /// The error text.
    pub message: String,
}

/// The outcome of a skill read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SkillReadOutcome {
    /// The skill was read.
    Success {
        /// Always true.
        ok: True,
        /// The text of the skill.
        text: String,
    },
    /// The skill could not be read.
    Failure {
        /// Always false.
        ok: False,
        /// The error reading the skill.
        error: SkillError,
    },
}

/// The reply to a skill read command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillReadReply {
    /// The ID of the command this reply answers.
    pub command_id: CommandId,
    /// The read outcome.
    #[serde(flatten)]
    pub outcome: SkillReadOutcome,
}
