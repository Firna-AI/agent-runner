//! Send approval decisions and backend tool results to a runner.

use std::collections::BTreeMap;

use runner_protocol::backend_tools::{ToolCall, ToolResult};
use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::ids::{CommandId, SecretName};
use runner_protocol::secrets::{SecretDeny, SecretGrant, SecretRequest};
use runner_protocol::sensitive::SensitiveString;

use crate::{CommandSender, Error};

impl CommandSender {
    /// Grant values to a single secret request received from the runner.
    pub async fn grant_secrets(
        &self,
        command_id: CommandId,
        request: &SecretRequest,
        values: BTreeMap<SecretName, SensitiveString>,
    ) -> Result<(), Error> {
        self.send(Command::Builtin(BuiltinCommand::SecretGrant(SecretGrant {
            command_id,
            request_id: request.request_id.clone(),
            values,
        })))
        .await
    }

    /// Deny a single secret request, with an optional message for the agent.
    pub async fn deny_secrets(
        &self,
        command_id: CommandId,
        request: &SecretRequest,
        message: Option<String>,
    ) -> Result<(), Error> {
        self.send(Command::Builtin(BuiltinCommand::SecretDeny(SecretDeny {
            command_id,
            request_id: request.request_id.clone(),
            message,
        })))
        .await
    }

    /// Return text and the error flag for a backend tool invocation.
    pub async fn reply_to_tool(
        &self,
        command_id: CommandId,
        call: &ToolCall,
        text: String,
        is_error: bool,
    ) -> Result<(), Error> {
        self.send(Command::Builtin(BuiltinCommand::ToolResult(ToolResult {
            command_id,
            call_id: call.call_id.clone(),
            text,
            is_error: is_error.then_some(true),
        })))
        .await
    }
}
