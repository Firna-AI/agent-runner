//! Relay a live turn's Git credential request through the runner.

mod launch;
pub mod socket;

use async_trait::async_trait;
use runner_protocol::credentials::GatewayCredential;
use runner_protocol::sensitive::SensitiveString;

use crate::services::Services;

pub use self::launch::GitCredentialConfig;

/// The runner's connection to a Git credential gateway.
#[cfg_attr(test, unimock::unimock(api = GatewayMock))]
#[async_trait]
pub trait Gateway: Send + Sync {
    /// Exchange a turn token for a GitHub credential at the backend's route.
    async fn request(
        &self,
        endpoint: &str,
        turn_token: &SensitiveString,
    ) -> Option<SensitiveString>;
}

impl Services {
    /// Fetch a credential for an authenticated live turn and register it with the output filter.
    ///
    /// The private runner server owns authentication and cancellation for the agent process.
    pub async fn git_credential(&self, credential: &GatewayCredential) -> Option<SensitiveString> {
        let endpoint = credential.git_credential_url.as_deref()?;
        let gateway = self.git_credentials.as_ref()?;
        let token = gateway.request(endpoint, &credential.token).await?;
        self.filter.register_token(&token).ok()?;
        Some(token)
    }
}

#[cfg(test)]
#[path = "_tests_/relay_tests.rs"]
mod relay_tests;
