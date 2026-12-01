//! Turn-token revocation, shared by the runner and the gateway.

mod client;
mod file;

use std::sync::Arc;
use std::time::Duration;

use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;

use crate::token::{Claims, TokenPrefix};

pub use self::client::{Client, Unavailable};
pub(crate) use self::file::DenyList;

pub(crate) const PATH: &str = "/v1/turn/revoke";
pub(crate) const DEFAULT_RETENTION: Duration = Duration::from_secs(86_400);

/// The signed claims and digest of a token checked by the gateway.
pub struct VerifiedToken {
    claims: Claims,
    digest: String,
    checked_at: Timestamp,
    prefix: TokenPrefix,
}

impl VerifiedToken {
    pub(crate) fn new(
        claims: Claims,
        digest: String,
        checked_at: Timestamp,
        prefix: TokenPrefix,
    ) -> Self {
        Self {
            claims,
            digest,
            checked_at,
            prefix,
        }
    }

    /// The signed claims, including the turn ID and expiry.
    pub fn claims(&self) -> &Claims {
        &self.claims
    }

    /// The unpadded base64url SHA-256 digest of the signed token.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// The time at which the gateway checked the token.
    pub fn checked_at(&self) -> Timestamp {
        self.checked_at
    }

    pub(crate) fn matches_login(&self, agent: Agent, kind: LoginKind) -> bool {
        self.claims.agent == agent && self.prefix == TokenPrefix::for_login(agent, kind)
    }
}

/// A turn revocation store operation failed.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("[runner-sidecar/revocation] revocation store unavailable")]
pub struct RevocationStoreError;

/// Decide whether a checked turn can start another request.
#[async_trait::async_trait]
pub trait RevocationStore: Send + Sync {
    /// Refuse revoked tokens until they expire, and refuse ended turns if known.
    async fn permits(&self, token: &VerifiedToken) -> Result<bool, RevocationStoreError>;

    /// Record a revocation. Return success when it is durable and visible
    /// to every gateway that shares the store.
    async fn revoke(&self, token: &VerifiedToken) -> Result<(), RevocationStoreError>;
}

pub(crate) async fn revoke(
    store: Arc<dyn RevocationStore>,
    token: VerifiedToken,
) -> Result<(), RevocationStoreError> {
    tokio::spawn(async move { store.revoke(&token).await })
        .await
        .or(Err(RevocationStoreError))?
}
