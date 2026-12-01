//! Runner access to the turn-token revocation service.

use async_trait::async_trait;
use runner_protocol::sensitive::SensitiveString;

/// The gateway URL cannot be used for revocation or the gateway did not confirm it.
#[derive(Debug, thiserror::Error)]
#[error("[runner-core] turn revocation unavailable")]
pub struct Unavailable;

/// Revoke an ended turn's token at its configured gateway.
#[async_trait]
pub trait Revoker: Send + Sync {
    /// Build the target for `revoke` without sending the token or making a network call.
    fn revocation_url(&self, gateway: &str) -> Result<String, Unavailable>;

    /// Send the token to the revocation route for the turn's model base URL.
    async fn revoke(&self, gateway: &str, token: &SensitiveString) -> Result<(), Unavailable>;
}
