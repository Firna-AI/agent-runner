//! Recognize provider replies that refuse a refresh grant.

use reqwest::Response;
use serde::Deserialize;

const MAX_ERROR_BODY: usize = 64 * 1024;

pub(super) async fn bad_grant_from_error_body(mut response: Response) -> bool {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_ERROR_BODY as u64)
    {
        return false;
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= MAX_ERROR_BODY - body.len() => {
                body.extend_from_slice(&chunk);
            }
            Ok(None) => return bad_grant(&body),
            Ok(Some(_)) | Err(_) => return false,
        }
    }
}

pub(super) fn bad_grant(body: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct GrantError {
        error: ErrorCode,
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ErrorCode {
        String(String),
        Object { code: String },
    }

    if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return false;
    }
    let Ok(GrantError { error }) = serde_json::from_slice(body) else {
        return false;
    };
    let code = match error {
        ErrorCode::String(code) | ErrorCode::Object { code } => code,
    };
    [
        "invalid_grant",
        "bad_refresh_token",
        "refresh_token_expired",
        "refresh_token_reused",
        "refresh_token_invalidated",
    ]
    .into_iter()
    .any(|known| code.eq_ignore_ascii_case(known))
}
