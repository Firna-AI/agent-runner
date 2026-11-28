//! Refuse invalid credentials and routes before opening an upstream request.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::http::StatusCode;
use tempfile::TempDir;

use super::assert_error;
use super::support::{FUTURE, Server, api_key_logins, client, gateway, signed, token};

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
    for with_bearer in [false, true] {
        let request = client
            .post(format!("{claude}?token={valid}"))
            .header("user-agent", "claude-cli/1")
            .header("anthropic-beta", "claude-code-20250219");
        let request = if with_bearer {
            request.bearer_auth(&valid)
        } else {
            request
        };
        assert_error(
            request.send().await.unwrap(),
            StatusCode::UNAUTHORIZED,
            "turn_token_invalid",
            "query token",
        )
        .await;
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}
