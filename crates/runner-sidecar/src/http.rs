//! Outbound HTTP with a fixed credential destination and no implicit retries.

use std::error::Error as _;
use std::iter::successors;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, Request, Response};
use futures_util::TryStreamExt as _;
use reqwest::{Client, ClientBuilder, RequestBuilder, Url};

use crate::destination::{AddressRefused, AddressRule, CheckedResolver, Lookup};
use crate::error::Error;

#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/http] upstream unavailable")]
pub(crate) struct UpstreamUnavailable;

/// A model request that got no answer from its upstream.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SendError {
    /// The connection or the exchange failed.
    #[error("[runner-sidecar/http] upstream unavailable")]
    Unavailable,
    /// The rule of the gateway client refused the address of the upstream.
    #[error("[runner-sidecar/http] upstream address refused")]
    Refused,
}

pub(crate) fn client() -> Result<Client, Error> {
    builder().build().or(Err(Error::Client))
}

fn builder() -> ClientBuilder {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .connect_timeout(Duration::from_secs(20))
}

/// The client of the gateway for model upstreams and token endpoints. It
/// connects only to the addresses that its rule permits.
pub(crate) struct GatewayClient {
    client: Client,
    rule: AddressRule,
}

impl GatewayClient {
    /// A client that checks each host name through `lookup` and each address
    /// literal before the request.
    pub(crate) fn new(rule: AddressRule, lookup: Arc<dyn Lookup>) -> Result<Self, Error> {
        let client = builder()
            .dns_resolver(CheckedResolver::new(rule, lookup))
            .build()
            .or(Err(Error::Client))?;
        Ok(Self { client, rule })
    }

    /// A request to `url`. It fails when the host of `url` is an address
    /// literal that the rule refuses. The resolver checks the addresses of a
    /// host name.
    pub(crate) fn request(
        &self,
        method: Method,
        url: Url,
    ) -> Result<RequestBuilder, AddressRefused> {
        self.rule.check_literal(&url)?;
        Ok(self.client.request(method, url))
    }
}

#[async_trait::async_trait]
pub(crate) trait ModelHttp: Send + Sync {
    async fn send(&self, url: Url, request: Request<Bytes>) -> Result<Response<Body>, SendError>;
}

#[async_trait::async_trait]
impl ModelHttp for GatewayClient {
    async fn send(&self, url: Url, request: Request<Bytes>) -> Result<Response<Body>, SendError> {
        let (parts, body) = request.into_parts();
        let mut request = self.request(parts.method, url)?.headers(parts.headers);
        if !body.is_empty() {
            request = request.body(body);
        }
        let upstream = request.send().await?;
        let mut response = Response::new(Body::empty());
        *response.status_mut() = upstream.status();
        *response.headers_mut() = upstream.headers().clone();
        *response.body_mut() =
            Body::from_stream(upstream.bytes_stream().map_err(|_| UpstreamUnavailable));
        Ok(response)
    }
}

impl From<AddressRefused> for SendError {
    fn from(_: AddressRefused) -> Self {
        Self::Refused
    }
}

impl From<reqwest::Error> for SendError {
    /// `Refused` when the source chain of the error holds the refusal of the
    /// resolver, and `Unavailable` for each other failure.
    fn from(error: reqwest::Error) -> Self {
        if successors(error.source(), |&cause| cause.source())
            .any(|cause| cause.is::<AddressRefused>())
        {
            Self::Refused
        } else {
            Self::Unavailable
        }
    }
}

#[cfg(test)]
#[path = "_tests_/http_tests.rs"]
mod http_tests;
