//! Relay a live turn's Git credential request through the runner.

pub mod socket;

use async_trait::async_trait;
use runner_protocol::credentials::TurnCredential;
use runner_protocol::sensitive::SensitiveString;

use crate::AgentStart;
use crate::services::Services;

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
    pub async fn git_credential(&self, credential: &TurnCredential) -> Option<SensitiveString> {
        let endpoint = credential.git_credential_url.as_deref()?;
        let gateway = self.git_credentials.as_ref()?;
        let token = gateway.request(endpoint, &credential.token).await?;
        self.filter.register_token(&token).ok()?;
        Some(token)
    }
}

impl AgentStart {
    /// Scoped Git configuration for a process that uses the private runner server.
    ///
    /// Apply both entries in order to reset inherited helpers for HTTPS GitHub.
    pub fn git_credential_config(&self) -> Option<[(&'static str, &'static str); 2]> {
        self.credential.git_credential_url.as_ref()?;
        Some([
            ("credential.https://github.com.helper", ""),
            (
                "credential.https://github.com.helper",
                "!agent-runner git-credential",
            ),
        ])
    }
}

#[cfg(test)]
#[path = "_tests_/relay_tests.rs"]
mod relay_tests;
