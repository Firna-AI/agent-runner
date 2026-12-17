//! Credential fields supplied for a turn.

use std::cell::Cell;

use http::Uri;
use serde::{Deserialize, Serialize};
use url::{SyntaxViolation, Url};

use crate::ids::{AccountId, UserId};
use crate::sensitive::SensitiveString;

use self::wire::WireCredential;

mod wire;

/// A gateway login kind behind a signed turn token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoginKind {
    /// A subscription token or a ChatGPT sign-in.
    Token,
    /// A provider API key.
    #[serde(rename = "api-key")]
    ApiKey,
}

/// The kind of credential used by a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnLoginKind {
    /// A subscription token or a ChatGPT sign-in.
    Token,
    /// A provider API key.
    ApiKey,
    /// The agent's local login, offered separately from gateway login kinds.
    Machine,
}

impl From<LoginKind> for TurnLoginKind {
    fn from(kind: LoginKind) -> Self {
        match kind {
            LoginKind::Token => Self::Token,
            LoginKind::ApiKey => Self::ApiKey,
        }
    }
}

/// A supported setting for the Claude prompt cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptCacheTtl {
    /// Keep the prompt cache for one hour.
    #[serde(rename = "1h")]
    OneHour,
}

/// The public account claims supplied for a Codex sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountClaims {
    /// The account ID.
    pub account_id: AccountId,
    /// The account email.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// The account plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_type: Option<String>,
    /// The user ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<UserId>,
}

/// The gateway and temporary credential for one turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayCredential {
    /// The base URL of the model gateway.
    pub gateway_url: String,
    /// The signed turn token.
    pub token: SensitiveString,
    /// The login kind behind the turn token.
    pub login_kind: LoginKind,
    /// Public claims for a Codex sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AccountClaims>,
    /// The requested Claude cache lifetime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_ttl: Option<PromptCacheTtl>,
    /// The Git credential gateway route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_credential_url: Option<String>,
}

/// The authentication supplied for one turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WireCredential", into = "WireCredential")]
pub enum TurnCredential {
    /// Use a signed token through a model gateway.
    Gateway(GatewayCredential),
    /// Use the agent's own login on this machine.
    Machine,
}

impl TurnCredential {
    /// Get the login kind used for this turn.
    pub fn login_kind(&self) -> TurnLoginKind {
        match self {
            Self::Gateway(credential) => credential.login_kind.into(),
            Self::Machine => TurnLoginKind::Machine,
        }
    }

    /// Get the gateway details when the turn uses a gateway.
    pub fn gateway(&self) -> Option<&GatewayCredential> {
        match self {
            Self::Gateway(credential) => Some(credential),
            Self::Machine => None,
        }
    }
}

/// Parse an HTTP or HTTPS request target without user information or a query.
/// Fragments are omitted from the returned URL.
pub fn parse_gateway_url(input: &str) -> Option<Url> {
    let has_user_info = Cell::new(false);
    let mut url = Url::options()
        .syntax_violation_callback(Some(&|violation| {
            if violation == SyntaxViolation::EmbeddedCredentials {
                has_user_info.set(true);
            }
        }))
        .parse(input)
        .ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || has_user_info.get()
        || url.query().is_some()
    {
        return None;
    }
    url.set_fragment(None);
    url.as_str().parse::<Uri>().ok()?;
    Some(url)
}
