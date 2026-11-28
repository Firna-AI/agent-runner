//! Cancel a Git credential lookup and reply when its authenticated turn ends.

use tokio::io::AsyncWrite;

use crate::services::Services;

use super::framing::write_frame;
use super::mcp::McpError;
use super::registry::Session;
use super::wire::SocketReply;

impl Session {
    pub(super) async fn write_git_credential(
        &self,
        services: &Services,
        output: &mut (dyn AsyncWrite + Unpin + Send),
    ) -> Result<(), McpError> {
        let reply = async {
            let token = match &self.git_turn_credential {
                Some(credential) => services.git_credential(credential).await,
                None => None,
            };
            if self.is_ended() {
                return Ok(());
            }
            write_frame(output, &SocketReply::GitCredential(token)).await
        };
        tokio::select! {
            biased;
            _ = self.ended() => Ok(()),
            result = reply => result,
        }
    }
}

#[cfg(test)]
#[path = "_tests_/git_credential_tests.rs"]
mod git_credential_tests;
