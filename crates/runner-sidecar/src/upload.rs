//! Bounded request bodies and foreground-only OpenAI requests.

use std::error::Error as _;

use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderMap, header};
use http_body_util::LengthLimitError;
use runner_protocol::wire::False;
use serde::Deserialize;

use crate::refusal::Refusal;

const MAX_BODY: usize = 100_000_000;

#[derive(Deserialize)]
struct Foreground {
    #[serde(default, rename = "background")]
    _background: False,
}

pub(crate) async fn receive(
    headers: &HeaderMap,
    body: Body,
    codex_upload: bool,
) -> Result<Bytes, Refusal> {
    if headers
        .get(header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok())
        .and_then(|length| length.parse::<u64>().ok())
        .is_some_and(|length| length > MAX_BODY as u64)
    {
        return Err(Refusal::TooLarge);
    }
    if codex_upload && headers.contains_key(header::CONTENT_ENCODING) {
        return Err(Refusal::Request);
    }
    let bytes = match to_bytes(body, MAX_BODY).await {
        Ok(bytes) => bytes,
        Err(error)
            if error
                .source()
                .is_some_and(|source| source.is::<LengthLimitError>()) =>
        {
            return Err(Refusal::TooLarge);
        }
        Err(_) => return Err(Refusal::Request),
    };
    if codex_upload {
        if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(Refusal::Request);
        }
        let json = std::str::from_utf8(&bytes).or(Err(Refusal::Request))?;
        serde_json::from_str::<Foreground>(json).or(Err(Refusal::Request))?;
    }
    Ok(bytes)
}
