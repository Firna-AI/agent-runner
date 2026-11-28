//! Cancel a Git credential exchange when its authenticated turn ends.

use runner_protocol::sensitive::SensitiveString;

use crate::services::Services;

use super::registry::Session;

impl Session {
    pub(super) async fn request_git_credential(
        &self,
        services: &Services,
    ) -> Option<SensitiveString> {
        let credential = self.git_turn_credential.as_ref()?;
        tokio::select! {
            biased;
            _ = self.ended() => None,
            token = services.git_credential(credential) => token.filter(|_| !self.is_ended()),
        }
    }
}
