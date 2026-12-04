//! Login records and the store that owns their OAuth rotations.

use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use serde::{Deserialize, Serialize};
use url::Url;

/// The separate model and GitHub namespaces for login IDs.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LoginId {
    /// A login for a model provider.
    Model(String),
    /// A GitHub login.
    GitHub(String),
}

/// A model login as read from the store.
#[derive(Clone)]
pub struct ModelLogin {
    /// The agent that can use this login.
    pub agent: Agent,
    /// An explicit upstream override, or `None` for the provider default.
    pub upstream: Option<Url>,
    /// The credential to use with the upstream.
    pub credential: ModelCredential,
}

/// The model provider's credential.
#[derive(Clone)]
pub enum ModelCredential {
    /// A static API key.
    ApiKey(SensitiveString),
    /// A Claude subscription token with no refresh token, such as one from
    /// `claude setup-token`. The gateway never refreshes or renews it.
    FixedToken(SensitiveString),
    /// An OAuth grant that the gateway can rotate.
    OAuth {
        /// The latest saved grant.
        tokens: Tokens,
        /// The pinned account ID, required for ChatGPT OAuth.
        account_id: Option<String>,
        /// An explicit refresh endpoint, or `None` for the provider default.
        refresh_url: Option<Url>,
        /// An explicit OAuth client ID, or `None` for the provider default.
        client_id: Option<String>,
    },
}

/// An expiring user grant for a GitHub App.
#[derive(Clone)]
pub struct GitHubLogin {
    /// The latest saved grant.
    pub tokens: Tokens,
    /// The OAuth client that owns the grant.
    pub client_id: String,
    /// The secret of the OAuth client.
    pub client_secret: SensitiveString,
    /// An explicit refresh endpoint, or `None` for the GitHub default.
    pub refresh_url: Option<Url>,
}

/// The credentials and expiry saved together during rotation.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Tokens {
    /// The credential sent to the upstream.
    pub access_token: SensitiveString,
    /// The credential used to exchange the grant.
    pub refresh_token: SensitiveString,
    /// The expiry of the access token in Unix milliseconds.
    pub expires_at: Timestamp,
}

/// The result of a failed login store operation.
#[derive(Clone, Copy, Debug, thiserror::Error)]
pub enum LoginStoreError {
    /// The operation could not complete.
    #[error("[runner-sidecar/logins] login store unavailable")]
    Unavailable,
    /// The login or its expected credentials have been replaced or removed.
    #[error("[runner-sidecar/logins] login superseded")]
    Superseded,
}

/// A provider refusal that lasts until the owner of the login acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoginRefusal {
    /// The provider answered HTTP 401 to a model request with an API key or fixed token.
    Unauthorized,
    /// The provider answered HTTP 401 again in the same request after an OAuth refresh.
    UnauthorizedAfterRefresh,
    /// The token endpoint refused to refresh an OAuth or GitHub login because its grant is bad.
    RefreshRefused,
}

/// Read the current records and coordinate OAuth rotation across gateways.
#[cfg_attr(test, unimock::unimock(api = LoginStoreMock))]
#[async_trait::async_trait]
pub trait LoginStore: Send + Sync {
    /// Read a model login and its latest saved credentials.
    async fn model_login(&self, id: &str) -> Result<Option<ModelLogin>, LoginStoreError>;

    /// Read a GitHub login and its latest saved credentials.
    async fn github_login(&self, id: &str) -> Result<Option<GitHubLogin>, LoginStoreError>;

    /// Wait for the exclusive right to rotate this login across all gateways.
    /// Return `LoginStoreError::Superseded` if the login is gone.
    /// Reads and rotation of other login IDs remain available while it is held.
    /// Dropping an acquisition future must release any right it acquired.
    async fn lock_tokens(&self, id: &LoginId) -> Result<Box<dyn TokenLock>, LoginStoreError>;

    /// List the OAuth login IDs that the gateway should renew while idle.
    async fn renewable_logins(&self) -> Result<Vec<LoginId>, LoginStoreError> {
        Ok(Vec::new())
    }

    /// Record that the provider refused this login.
    /// The gateway calls this once per refusal on a background task that
    /// `Gateway::finish` waits for. The default records nothing.
    async fn login_refused(
        &self,
        _id: &LoginId,
        _refusal: LoginRefusal,
    ) -> Result<(), LoginStoreError> {
        Ok(())
    }
}

/// An exclusive right to rotate one login. Dropping it releases that right.
#[cfg_attr(test, unimock::unimock(api = TokenLockMock))]
#[async_trait::async_trait]
pub trait TokenLock: Send + Sync {
    /// Atomically compare the stored tokens with `expected` and save `tokens`.
    /// Return success after the new tokens are durable and visible to readers.
    /// Return `Superseded` when the record is absent or the comparison fails.
    /// Keep the right valid for another attempt after `Unavailable`.
    async fn save(&mut self, expected: &Tokens, tokens: &Tokens) -> Result<(), LoginStoreError>;
}
