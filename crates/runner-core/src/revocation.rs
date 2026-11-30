//! Runner access to the turn-token revocation service.

use async_trait::async_trait;
use runner_protocol::sensitive::SensitiveString;

/// The gateway did not confirm revocation.
#[derive(Debug, thiserror::Error)]
#[error("[runner-core] turn revocation unavailable")]
pub struct Unavailable;

/// Revoke an ended turn's token at its configured gateway.
#[async_trait]
pub trait Revoker: Send + Sync {
    /// Send the token to the revocation route for the turn's model base URL.
    async fn revoke(&self, gateway: &str, token: &SensitiveString) -> Result<(), Unavailable>;
}
