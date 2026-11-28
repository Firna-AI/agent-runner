//! Model gateway policy and forwarding over real loopback HTTP.

#[path = "gateway/git_tests.rs"]
mod git_tests;
#[path = "gateway/idle_tests.rs"]
mod idle_tests;
#[path = "gateway/oauth_tests.rs"]
mod oauth_tests;
#[path = "gateway/stream_tests.rs"]
mod stream_tests;
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use support::{
    CLAUDE_KEY, FUTURE, OPENAI_KEY, Server, api_key_logins, client, gateway, signed, token,
};

#[tokio::test]
async fn claude_swaps_credentials_and_preserves_permitted_parts() {
    let (observed, mut received) = tokio::sync::mpsc::unbounded_channel();
    let upstream = Server::start(Router::new().fallback(move |request: Request| {
        let observed = observed.clone();
        async move {
            let (parts, body) = request.into_parts();
            observed
                .send((parts, to_bytes(body, 1_024).await.unwrap()))
                .unwrap();
            (
                [
                    ("content-type", "text/event-stream"),
                    ("set-cookie", "private=1"),
                ],
                "data: changed?\n\n",
            )
        }
    }))
    .await;
    let dir = TempDir::new().unwrap();
    let sidecar = gateway(&dir, &api_key_logins(&upstream.url())).await;
    let turn = token("sk-ant-api-", "claude", "claude-key", None);
    let body = r#"{ "stream": true }"#;
    let client = client();
    for auth in ["authorization", "x-api-key"] {
        let value = if auth == "authorization" {
            format!("Bearer {turn}")
        } else {
            turn.clone()
        };
        let response = client
            .post(format!(
                "{}/v1/model/claude/v1/messages?beta=true",
                sidecar.url()
            ))
            .header(auth, value)
            .header("user-agent", "claude-cli/1")
            .header(
                "anthropic-beta",
                "claude-code-20250219, oauth-2025-04-20, keep-this",
            )
            .header("x-stainless-lang", "js")
            .header("x-claude-code-client", "cli")
            .header("cookie", "private=1")
            .header("x-unapproved", "drop")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers().get("set-cookie"), None);
        assert_eq!(response.text().await.unwrap(), "data: changed?\n\n");
        let (request, uploaded) = received.try_recv().unwrap();
        assert_eq!(
            request.uri.path_and_query().unwrap().as_str(),
            "/anthropic/v1/messages?beta=true"
        );
        assert_eq!(uploaded, body);
        assert_eq!(request.headers["x-api-key"], CLAUDE_KEY);
        assert_eq!(
            request.headers["anthropic-beta"],
            "claude-code-20250219, keep-this"
        );
        assert_eq!(request.headers["x-stainless-lang"], "js");
        assert_eq!(request.headers["x-claude-code-client"], "cli");
        for name in ["authorization", "cookie", "x-unapproved"] {
            assert_eq!(request.headers.get(name), None, "{name}");
        }
    }
}

#[tokio::test]
async fn invalid_turn_tokens_and_disallowed_routes_never_reach_upstream() {
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = Server::start(Router::new().fallback({
        let calls = calls.clone();
        move || async move {
            calls.fetch_add(1, Ordering::Relaxed);
            StatusCode::OK
        }
    }))
    .await;
    let dir = TempDir::new().unwrap();
    let sidecar = gateway(&dir, &api_key_logins(&upstream.url())).await;
    let valid = token("sk-ant-api-", "claude", "claude-key", None);
    let expired = signed("sk-ant-api-", "claude", "claude-key", "fixture", 0, None);
    let unknown_kid = signed("sk-ant-api-", "claude", "claude-key", "other", FUTURE, None);
    let wrong_login = token("sk-ant-api-", "claude", "codex-key", None);
    let wrong_prefix = token("sk-ant-oat01-", "claude", "claude-key", None);
    let changed_prefix = valid.replacen("sk-ant-api-", "sk-ant-oat01-", 1);
    let malformed = format!("{valid}=");
    let client = client();
    let claude = format!("{}/v1/model/claude/v1/messages", sidecar.url());
    for (name, turn) in [
        ("expired", expired),
        ("kid", unknown_kid),
        ("login agent", wrong_login),
        ("login kind", wrong_prefix),
        ("signed prefix", changed_prefix),
        ("padding", malformed),
    ] {
        let response = client
            .post(&claude)
            .bearer_auth(turn)
            .header("user-agent", "claude-cli/1")
            .header("anthropic-beta", "claude-code-20250219")
            .send()
            .await
            .unwrap();
        assert_error(
            response,
            StatusCode::UNAUTHORIZED,
            "turn_token_invalid",
            name,
        )
        .await;
    }

    let response = client
        .get(format!(
            "{}/v1/model/codex/backend-api/codex/models",
            sidecar.url()
        ))
        .bearer_auth(&valid)
        .send()
        .await
        .unwrap();
    assert_error(
        response,
        StatusCode::FORBIDDEN,
        "turn_token_invalid",
        "wrong route agent",
    )
    .await;
    let response = client
        .post(&claude)
        .bearer_auth(&valid)
        .send()
        .await
        .unwrap();
    assert_error(
        response,
        StatusCode::FORBIDDEN,
        "model_client_not_allowed",
        "missing markers",
    )
    .await;
    let response = client
        .get(&claude)
        .bearer_auth(&valid)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = client
        .get(format!(
            "{}/v1/model/codex/backend-api/codex/models",
            sidecar.url()
        ))
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = client
        .post(format!("{claude}?token={valid}"))
        .header("user-agent", "claude-cli/1")
        .header("anthropic-beta", "claude-code-20250219")
        .send()
        .await
        .unwrap();
    assert_error(
        response,
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "query token",
    )
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn codex_requires_a_foreground_object_and_caps_uploads() {
    let (observed, mut received) = tokio::sync::mpsc::unbounded_channel();
    let upstream = Server::start(Router::new().fallback(move |request: Request| {
        let observed = observed.clone();
        async move {
            let (parts, body) = request.into_parts();
            observed
                .send((parts, to_bytes(body, 1_024).await.unwrap()))
                .unwrap();
            StatusCode::OK
        }
    }))
    .await;
    let dir = TempDir::new().unwrap();
    let sidecar = gateway(&dir, &api_key_logins(&upstream.url())).await;
    let turn = token("sk-", "codex", "codex-key", None);
    let client = client();
    let address = format!("{}/v1/model/codex/responses", sidecar.url());
    for (name, body, encoding) in [
        ("array", "[]", None),
        ("concatenated objects", "{}{}", None),
        ("background", r#"{"background":true}"#, None),
        ("null", r#"{"background":null}"#, None),
        ("encoded", "{}", Some("gzip")),
    ] {
        let request = client.post(&address).bearer_auth(&turn).body(body);
        let response = match encoding {
            Some(encoding) => request.header("content-encoding", encoding),
            None => request,
        }
        .send()
        .await
        .unwrap();
        assert_error(
            response,
            StatusCode::BAD_REQUEST,
            "model_request_refused",
            name,
        )
        .await;
    }
    let status = client
        .post(&address)
        .bearer_auth(&turn)
        .header("content-length", "100000001")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        received.try_recv().unwrap_err(),
        tokio::sync::mpsc::error::TryRecvError::Empty
    );

    let body = r#" { "background": false, "input": [{"background": true}] } "#;
    let response = client
        .post(&address)
        .bearer_auth(&turn)
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let (request, uploaded) = received.try_recv().unwrap();
    assert_eq!(request.uri.path(), "/v1/responses");
    assert_eq!(
        request.headers["authorization"],
        format!("Bearer {OPENAI_KEY}")
    );
    assert_eq!(uploaded, body);
}

async fn assert_error(response: reqwest::Response, status: StatusCode, code: &str, case: &str) {
    assert_eq!(response.status(), status, "{case}");
    let answer: Value = response.json().await.unwrap();
    assert_eq!(answer["error"]["code"], json!(code), "{case}");
}
