//! Compose the runner's revocation service with the sidecar HTTP client.

use runner_core::async_trait;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::revocation::{Revoker, Unavailable};
use runner_sidecar::revocation::Client;

pub(crate) struct Gateway(pub(crate) Client);

#[async_trait]
impl Revoker for Gateway {
    fn revocation_url(&self, gateway: &str) -> Result<String, Unavailable> {
        Client::revocation_url(gateway)
            .map(Into::into)
            .or(Err(Unavailable))
    }

    async fn revoke(&self, gateway: &str, token: &SensitiveString) -> Result<(), Unavailable> {
        self.0.revoke(gateway, token).await.or(Err(Unavailable))
    }
}
