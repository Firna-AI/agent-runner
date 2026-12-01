//! Git credential exchange on the private runner socket.

use runner_protocol::sensitive::SensitiveString;

use crate::secrets::StdioMcp;

/// Fetch a GitHub token through the socket and key given to the agent process.
pub async fn request_from_environment() -> Option<SensitiveString> {
    StdioMcp::from_env().ok()?.git_credential().await
}
