//! Exchange refresh grants with Anthropic, OpenAI, and GitHub.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::{Client, Url};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::Timestamp;
use serde::{Deserialize, Serialize};

use crate::clock::Clock;

use super::{LoginUnavailable, Tokens};

/// Provider settings for a refresh exchange.
pub struct RefreshRequest {
    pub(crate) endpoint: Url,
    pub(crate) client_id: String,
    pub(crate) client_secret: Option<SensitiveString>,
    pub(crate) format: Format,
}

pub(crate) enum Format {
    Claude,
    ChatGpt,
    GitHub,
}

#[cfg_attr(test, unimock::unimock(api = RefreshMock))]
#[async_trait::async_trait]
pub(crate) trait Refresh: Send + Sync {
    async fn refresh(
        &self,
        request: &RefreshRequest,
        refresh_token: &SensitiveString,
    ) -> Result<Tokens, LoginUnavailable>;
}

pub(crate) struct HttpRefresh(pub(crate) Client, pub(crate) Arc<dyn Clock>);

#[derive(Serialize)]
struct GrantRequest<'a> {
    grant_type: &'static str,
    client_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_secret: Option<&'a SensitiveString>,
    refresh_token: &'a SensitiveString,
}

#[derive(Deserialize)]
struct GrantResponse {
    access_token: SensitiveString,
    refresh_token: Option<SensitiveString>,
    expires_in: Option<i64>,
}

#[async_trait::async_trait]
impl Refresh for HttpRefresh {
    async fn refresh(
        &self,
        request: &RefreshRequest,
        refresh_token: &SensitiveString,
    ) -> Result<Tokens, LoginUnavailable> {
        let response = self
            .0
            .post(request.endpoint.clone())
            .timeout(Duration::from_secs(30))
            .header("accept", "application/json")
            .json(&GrantRequest {
                grant_type: "refresh_token",
                client_id: &request.client_id,
                client_secret: request.client_secret.as_ref(),
                refresh_token,
            })
            .send()
            .await
            .or(Err(LoginUnavailable))?;
        if !response.status().is_success() {
            return Err(LoginUnavailable);
        }
        let reply: GrantResponse = response.json().await.or(Err(LoginUnavailable))?;
        let now = self.1.now().ok_or(LoginUnavailable)?.as_millis();
        let duration_expiry = reply
            .expires_in
            .and_then(|seconds| seconds.checked_mul(1000))
            .and_then(|duration| now.checked_add(duration));
        let expiry = if matches!(request.format, Format::ChatGpt) {
            jwt_expiry(reply.access_token.expose()).or(duration_expiry)
        } else {
            duration_expiry
        }
        .filter(|expires| *expires > now)
        .ok_or(LoginUnavailable)?;
        Ok(Tokens {
            access_token: reply.access_token,
            refresh_token: reply.refresh_token.unwrap_or_else(|| refresh_token.clone()),
            expires_at: Timestamp::from_millis(expiry).or(Err(LoginUnavailable))?,
        })
    }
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
