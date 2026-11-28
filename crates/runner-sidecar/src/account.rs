//! Validate routing metadata and keep Codex on the gateway.

use axum::body::{Body, to_bytes};
use axum::http::{HeaderValue, Response, header};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::endpoint::routed_endpoint;
use crate::refusal::Refusal;

#[derive(Deserialize)]
struct Metadata {
    workspace_backend_origin: String,
    account_routing_override: Constraint,
}

#[derive(Deserialize)]
enum Constraint {
    #[serde(rename = "NO_CONSTRAINT")]
    None,
    #[serde(rename = "us")]
    Us,
    #[serde(rename = "us_cr")]
    UsCr,
}

pub(crate) struct Routing {
    pub(crate) upstream: Url,
    pub(crate) constraint: Option<HeaderValue>,
}

pub(crate) async fn read(
    response: Response<Body>,
    base: &Url,
    account: &HeaderValue,
    custom: bool,
) -> Result<(Routing, Response<Body>), Refusal> {
    let (mut parts, body) = response.into_parts();
    if encoded(&parts.headers) {
        return Err(Refusal::Upstream);
    }
    let bytes = to_bytes(body, usize::MAX)
        .await
        .or(Err(Refusal::Upstream))?;
    let mut data: Value = serde_json::from_slice(&bytes).or(Err(Refusal::Upstream))?;
    let accounts = data
        .get_mut("accounts")
        .and_then(Value::as_array_mut)
        .ok_or(Refusal::Upstream)?;
    let mut selected = accounts.iter().filter(|candidate| {
        candidate
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| id == account)
    });
    let account = selected.next().ok_or(Refusal::Upstream)?.clone();
    if selected.next().is_some() {
        return Err(Refusal::Upstream);
    }
    let metadata: Metadata = serde_json::from_value(account).or(Err(Refusal::Upstream))?;
    let routing = Routing {
        upstream: routed_endpoint(base, &metadata.workspace_backend_origin, custom)
            .or(Err(Refusal::Upstream))?,
        constraint: match metadata.account_routing_override {
            Constraint::None => None,
            Constraint::Us => Some(HeaderValue::from_static("us")),
            Constraint::UsCr => Some(HeaderValue::from_static("us_cr")),
        },
    };
    for entry in accounts {
        let object = entry.as_object_mut().ok_or(Refusal::Upstream)?;
        for key in ["workspace_backend_origin", "account_routing_override"] {
            object.insert(key.to_owned(), Value::String("NO_CONSTRAINT".to_owned()));
        }
    }
    let body = serde_json::to_vec(&data).or(Err(Refusal::Upstream))?;
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok((routing, Response::from_parts(parts, Body::from(body))))
}

pub(crate) fn encoded(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .any(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
}
