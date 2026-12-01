//! Secret approval messages for one requested command.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::{CommandId, RequestId, SecretName, ThreadId, TurnId};
use crate::sensitive::SensitiveString;
use crate::wire::Timestamp;

/// A request from a running turn to run a command with secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretRequest {
    /// The request identity.
    pub request_id: RequestId,
    /// The thread that made the request.
    pub thread_id: ThreadId,
    /// The turn that made the request.
    pub turn_id: TurnId,
    /// The names requested as environment variables.
    pub names: Vec<SecretName>,
    /// The exact shell command text to approve.
    pub command: String,
    /// The reason supplied by the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When the request stops waiting for approval.
    pub expires_at: Timestamp,
}

/// The secret values the backend grants for one requested run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretGrant {
    /// The command identity.
    pub command_id: CommandId,
    /// The pending request being answered.
    pub request_id: RequestId,
    /// The secret values by their environment names.
    pub values: BTreeMap<SecretName, SensitiveString>,
}

/// The backend's refusal of a requested run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretDeny {
    /// The command identity.
    pub command_id: CommandId,
    /// The pending request being denied.
    pub request_id: RequestId,
    /// An optional reason from the backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
