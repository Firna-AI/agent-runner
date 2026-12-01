//! Send a bodyless revoke call to the configured model gateway origin.

use std::time::Duration;

use axum::http::{HeaderValue, StatusCode, header};
use runner_protocol::credentials::parse_gateway_url;
use runner_protocol::sensitive::SensitiveString;
use url::Url;

use crate::error::Error;
use crate::http;

use super::PATH;

/// The gateway could not confirm revocation of a turn token.
#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/revocation] turn revocation unavailable")]
pub struct Unavailable;

/// The runner's connection to the turn revocation route.
pub struct Client(reqwest::Client);

impl Client {
    /// Configure the client with trusted roots, no redirects, and no ambient proxies.
    pub fn new() -> Result<Self, Error> {
        Ok(Self(http::client()?))
    }

    /// Build the revoke URL at the gateway serving the model base URL.
    pub fn revocation_url(gateway_url: &str) -> Result<Url, Unavailable> {
        let mut url = parse_gateway_url(gateway_url).ok_or(Unavailable)?;
        let prefix = ["/v1/model/claude", "/v1/model/codex"]
            .iter()
            .find_map(|base| url.path().trim_end_matches('/').strip_suffix(base))
            .ok_or(Unavailable)?;
        url.set_path(&format!("{prefix}{PATH}"));
        Ok(url)
    }

    /// Revoke a turn token at the gateway serving the model base URL.
    pub async fn revoke(
        &self,
        gateway_url: &str,
        token: &SensitiveString,
    ) -> Result<(), Unavailable> {
        let url = Self::revocation_url(gateway_url)?;
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {}", token.expose())).or(Err(Unavailable))?;
        auth.set_sensitive(true);
        let response = self
            .0
            .post(url)
            .timeout(Duration::from_secs(2))
            .header(header::AUTHORIZATION, auth)
            .send()
            .await
            .or(Err(Unavailable))?;
        (response.status() == StatusCode::NO_CONTENT)
            .then_some(())
            .ok_or(Unavailable)
    }
}

#[cfg(test)]
#[path = "_tests_/client_tests.rs"]
mod client_tests;
