//! Request a GitHub login from the gateway on behalf of a turn.

use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderValue, StatusCode, header};
use futures_util::TryStreamExt as _;
use runner_protocol::credentials::parse_gateway_url;
use runner_protocol::sensitive::SensitiveString;

use crate::error::Error;
use crate::http;
use crate::login_record::valid_secret;

use super::Grant;

/// Failure to obtain a GitHub credential from the configured gateway.
#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/git] GitHub credential unavailable")]
pub struct Unavailable;

/// The runner's HTTP connection to the Git credential gateway.
pub struct Client(reqwest::Client);

impl Client {
    /// Configure the client with redirects and ambient proxies disabled.
    pub fn new() -> Result<Self, Error> {
        Ok(Self(http::client()?))
    }

    /// Send the current turn token in a bearer header and read the GitHub token.
    pub async fn request(
        &self,
        endpoint: &str,
        turn_token: &SensitiveString,
    ) -> Result<Option<SensitiveString>, Unavailable> {
        let url = parse_gateway_url(endpoint).ok_or(Unavailable)?;
        let mut auth = HeaderValue::from_str(&format!("Bearer {}", turn_token.expose()))
            .or(Err(Unavailable))?;
        auth.set_sensitive(true);
        let response = self
            .0
            .post(url)
            .timeout(Duration::from_secs(30))
            .header(header::AUTHORIZATION, auth)
            .send()
            .await
            .or(Err(Unavailable))?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        if response.status() != StatusCode::OK {
            return Err(Unavailable);
        }
        let body = Body::from_stream(response.bytes_stream().map_err(|_| Unavailable));
        let bytes = to_bytes(body, 64 * 1024).await.or(Err(Unavailable))?;
        let grant: Grant = serde_json::from_slice(&bytes).or(Err(Unavailable))?;
        if !valid_secret(&grant.token) {
            return Err(Unavailable);
        }
        Ok(Some(grant.token))
    }
}
