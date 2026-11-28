//! Outbound HTTP with a fixed credential destination and no implicit retries.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Request, Response};
use futures_util::TryStreamExt as _;
use reqwest::{Client, Url};

use crate::error::Error;

#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/http] upstream unavailable")]
pub(crate) struct UpstreamUnavailable;

pub(crate) fn client() -> Result<Client, Error> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .connect_timeout(Duration::from_secs(20))
        .build()
        .or(Err(Error::Client))
}

#[async_trait::async_trait]
pub(crate) trait ModelHttp: Send + Sync {
    async fn send(
        &self,
        url: Url,
        request: Request<Bytes>,
    ) -> Result<Response<Body>, UpstreamUnavailable>;
}

#[async_trait::async_trait]
impl ModelHttp for Client {
    async fn send(
        &self,
        url: Url,
        request: Request<Bytes>,
    ) -> Result<Response<Body>, UpstreamUnavailable> {
        let (parts, body) = request.into_parts();
        let mut request = self.request(parts.method, url).headers(parts.headers);
        if !body.is_empty() {
            request = request.body(body);
        }
        let upstream = request.send().await.or(Err(UpstreamUnavailable))?;
        let mut response = Response::new(Body::empty());
        *response.status_mut() = upstream.status();
        *response.headers_mut() = upstream.headers().clone();
        *response.body_mut() =
            Body::from_stream(upstream.bytes_stream().map_err(|_| UpstreamUnavailable));
        Ok(response)
    }
}
