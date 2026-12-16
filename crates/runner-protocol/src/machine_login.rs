//! Machine login offers and connection-local status checks.

use serde::{Deserialize, Serialize};

use crate::ids::CommandId;
use crate::turns::Agent;

/// The status reported by the agent program for its own login.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineLogin {
    /// Whether the agent program reports a working login.
    pub logged_in: bool,
    /// The program's authentication method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    /// The program's API provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_provider: Option<String>,
    /// The account email when the program reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// The organization name when the program reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    /// The account subscription type when the program reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_type: Option<String>,
}

/// Check the current machine login for an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginCheck {
    /// The command identity.
    pub command_id: CommandId,
    /// The agent program to check.
    pub agent: Agent,
}

/// The result of checking the machine login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginCheckReply {
    /// The ID of the command this reply answers.
    pub command_id: CommandId,
    /// The status when this agent supports machine login on the runner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_login: Option<MachineLogin>,
}
