//! Exchange refresh grants with Anthropic, OpenAI, and GitHub.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::{Method, StatusCode, Url};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::endpoint::resolve_endpoint;
use crate::error::Error;
use crate::http::GatewayClient;
use crate::login_record::valid_secret;
use crate::logins::{GitHubLogin, Tokens};

use super::grant_error::{bad_grant, bad_grant_from_error_body};

const CLAUDE_REFRESH: &str = "https://platform.claude.com/v1/oauth/token";
const CLAUDE_CLIENT: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CHATGPT_REFRESH: &str = "https://auth.openai.com/oauth/token";
const CHATGPT_CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const GITHUB_REFRESH: &str = "https://github.com/login/oauth/access_token";

/// Provider settings for a refresh exchange.
#[derive(Clone)]
pub struct RefreshRequest {
    pub(crate) endpoint: Url,
    pub(crate) client_id: String,
    pub(crate) client_secret: Option<SensitiveString>,
    pub(crate) format: Format,
}

impl RefreshRequest {
    pub(crate) fn model(
        agent: Agent,
        refresh_url: Option<&Url>,
        client_id: Option<&str>,
    ) -> Result<Self, Error> {
        let (format, default_url, default_client) = match agent {
            Agent::Claude => (Format::Claude, CLAUDE_REFRESH, CLAUDE_CLIENT),
            Agent::Codex => (Format::ChatGpt, CHATGPT_REFRESH, CHATGPT_CLIENT),
        };
        Ok(Self {
            endpoint: resolve_endpoint(refresh_url, default_url)?,
            client_id: client_id.unwrap_or(default_client).to_owned(),
            client_secret: None,
            format,
        })
    }

    pub(crate) fn github(login: &GitHubLogin) -> Result<Self, Error> {
        Ok(Self {
            endpoint: resolve_endpoint(login.refresh_url.as_ref(), GITHUB_REFRESH)?,
            client_id: login.client_id.clone(),
            client_secret: Some(login.client_secret.clone()),
            format: Format::GitHub,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Claude,
    ChatGpt,
    GitHub,
}

/// A failed exchange at the token endpoint.
#[derive(Clone, Copy, Debug, thiserror::Error)]
pub enum RefreshError {
    /// The provider refused the refresh grant.
    #[error("[runner-sidecar/oauth] provider refused the refresh grant")]
    Refused,
    /// The exchange failed without a refusal of the grant.
    #[error("[runner-sidecar/oauth] refresh unavailable")]
    Unavailable,
}

#[cfg_attr(test, unimock::unimock(api = RefreshMock))]
#[async_trait::async_trait]
pub(crate) trait Refresh: Send + Sync {
    async fn refresh(
        &self,
        request: &RefreshRequest,
        previous: &Tokens,
    ) -> Result<Tokens, RefreshError>;
}

pub(crate) struct HttpRefresh(pub(crate) Arc<GatewayClient>, pub(crate) Arc<dyn Clock>);

#[derive(Serialize)]
struct GrantRequest<'a> {
    grant_type: &'static str,
    client_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_secret: Option<&'a SensitiveString>,
    refresh_token: &'a SensitiveString,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum GrantResponse {
    Access {
        access_token: SensitiveString,
        refresh_token: Option<SensitiveString>,
        expires_in: Option<i64>,
    },
    Rotation {
        refresh_token: SensitiveString,
    },
}

#[async_trait::async_trait]
impl Refresh for HttpRefresh {
    async fn refresh(
        &self,
        request: &RefreshRequest,
        previous: &Tokens,
    ) -> Result<Tokens, RefreshError> {
        let response = self
            .0
            .request(Method::POST, request.endpoint.clone())
            .or(Err(RefreshError::Unavailable))?
            .timeout(Duration::from_secs(30))
            .header("accept", "application/json")
            .json(&GrantRequest {
                grant_type: "refresh_token",
                client_id: &request.client_id,
                client_secret: request.client_secret.as_ref(),
                refresh_token: &previous.refresh_token,
            })
            .send()
            .await
            .or(Err(RefreshError::Unavailable))?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            return Err(RefreshError::Refused);
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Err(RefreshError::Unavailable);
        }
        if !status.is_success() {
            return Err(if bad_grant_from_error_body(response).await {
                RefreshError::Refused
            } else {
                RefreshError::Unavailable
            });
        }
        let body = response.bytes().await.or(Err(RefreshError::Unavailable))?;
        if let Ok(reply) = serde_json::from_slice::<GrantResponse>(&body)
            && let Ok(tokens) = reply.tokens(&request.format, previous, self.1.now())
        {
            return Ok(tokens);
        }
        Err(if bad_grant(&body) {
            RefreshError::Refused
        } else {
            RefreshError::Unavailable
        })
    }
}

impl GrantResponse {
    fn tokens(
        self,
        format: &Format,
        previous: &Tokens,
        now: Option<Timestamp>,
    ) -> Result<Tokens, RefreshError> {
        let (access, refresh) = match self {
            Self::Access {
                access_token,
                refresh_token,
                expires_in,
            } => {
                let access = now
                    .and_then(|now| expires_at(format, &access_token, expires_in, now))
                    .filter(|_| valid_secret(&access_token))
                    .map(|expiry| (access_token, expiry));
                (access, refresh_token)
            }
            Self::Rotation { refresh_token } => (None, Some(refresh_token)),
        };
        let refresh_token = refresh.unwrap_or_else(|| previous.refresh_token.clone());
        if !valid_secret(&refresh_token) {
            return Err(RefreshError::Unavailable);
        }
        let (access_token, expires_at) = match access {
            Some(access) => access,
            None if refresh_token != previous.refresh_token => (
                previous.access_token.clone(),
                Timestamp::from_millis(0).or(Err(RefreshError::Unavailable))?,
            ),
            None => return Err(RefreshError::Unavailable),
        };
        Ok(Tokens {
            access_token,
            refresh_token,
            expires_at,
        })
    }
}

fn expires_at(
    format: &Format,
    token: &SensitiveString,
    expires_in: Option<i64>,
    now: Timestamp,
) -> Option<Timestamp> {
    let seconds = expires_in.and_then(|seconds| seconds.checked_mul(1000));
    let duration_expiry = seconds.and_then(|duration| now.as_millis().checked_add(duration));
    let expiry = if matches!(format, Format::ChatGpt) {
        jwt_expiry(token.expose()).or(duration_expiry)
    } else {
        duration_expiry
    };
    let expiry = Timestamp::from_millis(expiry?).ok()?;
    (expiry > now).then_some(expiry)
}

fn jwt_expiry(access: &str) -> Option<i64> {
    #[derive(Deserialize)]
    struct Expiry {
        exp: i64,
    }
    let mut parts = access.split('.');
    let (_, claims, _) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(claims).ok()?;
    serde_json::from_slice::<Expiry>(&decoded)
        .ok()?
        .exp
        .checked_mul(1000)
}
