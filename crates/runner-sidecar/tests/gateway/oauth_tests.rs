//! OAuth rotation and account routing through the model and Git gateways.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::IntoResponse as _;
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc;

use super::assert_error;
use super::support::{FUTURE, Server, client, gateway, private_file, token};

#[tokio::test]
async fn oauth_unauthorized_upload_is_sent_once_and_rotation_is_saved() {
    let dir = TempDir::new().unwrap();
    let saved = dir.path().join("claude.json");
    private_file(
        &saved,
        seed("old-access", "old-refresh", FUTURE).to_string(),
    );
    let (observed, mut received) = mpsc::unbounded_channel();
    let rejected = Arc::new(AtomicBool::new(false));
    let revoked = rejected.clone();
    let upstream = Server::start(Router::new().fallback(move |request: Request| {
        let observed = observed.clone();
        let revoked = revoked.clone();
        async move {
            let (parts, body) = request.into_parts();
            let body = to_bytes(body, 8192).await.unwrap();
            let response = match parts.uri.path() {
                "/refresh" if revoked.load(Ordering::Relaxed) => {
                    (StatusCode::FORBIDDEN, "new-refresh revoked").into_response()
                }
                "/refresh" => Json(rotation("new-access", "new-refresh")).into_response(),
                "/v1/messages/count_tokens"
                    if parts.headers["authorization"] == "Bearer old-access"
                        || revoked.load(Ordering::Relaxed) =>
                {
                    (StatusCode::UNAUTHORIZED, "old-access expired").into_response()
                }
                "/v1/messages/count_tokens" => (StatusCode::OK, "new result").into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            };
            observed.send((parts, body)).unwrap();
            response
        }
    }))
    .await;
    let settings = format!(
        "
[[logins]]
id = 'claude-oauth'
agent = 'claude'
kind = 'token'
token_file = 'claude.json'
refresh_url = '{0}/refresh'
upstream = '{0}'
",
        upstream.url()
    );
    let sidecar = gateway(&dir, &settings).await;
    let turn = token("sk-ant-oat01-", "claude", "claude-oauth", None);
    let client = client();
    let upload = || {
        client
            .post(format!(
                "{}/v1/model/claude/v1/messages/count_tokens",
                sidecar.url()
            ))
            .bearer_auth(&turn)
            .header("user-agent", "claude-cli/1")
            .header("anthropic-beta", "claude-code-20250219, oauth-2025-04-20")
            .body("{}")
    };
    let response = upload().send().await.unwrap();
    assert_error(
        response,
        StatusCode::BAD_GATEWAY,
        "model_upstream_unavailable",
        "OAuth upload",
    )
    .await;
    let (request, body) = received.try_recv().unwrap();
    assert_eq!(request.headers["authorization"], "Bearer old-access");
    assert_eq!(
        request.headers["anthropic-beta"],
        "claude-code-20250219, oauth-2025-04-20"
    );
    assert_eq!(body, "{}");
    let (request, body) = received.try_recv().unwrap();
    assert_eq!(request.uri.path(), "/refresh");
    let request: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(request["grant_type"], "refresh_token");
    assert_eq!(request["refresh_token"], "old-refresh");
    assert_eq!(
        received.try_recv().unwrap_err(),
        mpsc::error::TryRecvError::Empty
    );

    let persisted: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    assert_eq!(persisted["refresh_token"], "new-refresh");
    assert_eq!(persisted["access_token"], "new-access");
    assert_eq!(
        std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let response = upload().send().await.unwrap();
    assert_eq!(response.text().await.unwrap(), "new result");
    assert_eq!(
        received.try_recv().unwrap().0.headers["authorization"],
        "Bearer new-access"
    );

    rejected.store(true, Ordering::Relaxed);
    let response = upload().send().await.unwrap();
    assert_error(
        response,
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "refused refresh",
    )
    .await;
    assert_eq!(
        received.try_recv().unwrap().0.uri.path(),
        "/v1/messages/count_tokens"
    );
    assert_eq!(received.try_recv().unwrap().0.uri.path(), "/refresh");
    assert_eq!(
        received.try_recv().unwrap_err(),
        mpsc::error::TryRecvError::Empty
    );
}

#[tokio::test]
async fn chatgpt_replays_metadata_once_and_routes_from_the_pinned_account() {
    let dir = TempDir::new().unwrap();
    private_file(
        &dir.path().join("codex.json"),
        seed("codex-old", "refresh-old", FUTURE).to_string(),
    );
    let (observed, mut received) = mpsc::unbounded_channel();
    let routed = Server::start(Router::new().fallback(move |request: Request| {
        let observed = observed.clone();
        async move {
            let (parts, body) = request.into_parts();
            observed
                .send((parts, to_bytes(body, 8192).await.unwrap()))
                .unwrap();
            "routed"
        }
    }))
    .await;
    let routed_url = routed.url();
    let metadata = Arc::new(AtomicUsize::new(0));
    let checks = metadata.clone();
    let upstream = Server::start(Router::new().fallback(move |request: Request| {
        let routed_url = routed_url.clone();
        let checks = checks.clone();
        async move {
            match request.uri().path() {
                "/refresh" => Json(rotation("codex-new", "refresh-new")).into_response(),
                "/backend-api/wham/accounts/check" => {
                    checks.fetch_add(1, Ordering::Relaxed);
                    if request.headers()["authorization"] == "Bearer codex-old" {
                        return (StatusCode::UNAUTHORIZED, "codex-old").into_response();
                    }
                    assert_eq!(request.headers()["chatgpt-account-id"], "account-1");
                    Json(json!({"accounts": [
                        {"id": "account-1", "workspace_backend_origin": routed_url, "account_routing_override": "us_cr", "name": "Workspace"},
                        {"id": "account-2", "workspace_backend_origin": "https://example.invalid", "account_routing_override": "us"}
                    ]})).into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    })).await;
    let settings = format!(
        "
[[logins]]
id = 'chatgpt'
agent = 'codex'
kind = 'token'
account_id = 'account-1'
token_file = 'codex.json'
refresh_url = '{0}/refresh'
upstream = '{0}'
",
        upstream.url()
    );
    let sidecar = gateway(&dir, &settings).await;
    let turn = token("sk-", "codex", "chatgpt", None);
    let client = client();
    let base = format!("{}/v1/model/codex", sidecar.url());
    let response = client
        .get(format!("{base}/backend-api/wham/accounts/check"))
        .bearer_auth(&turn)
        .header("chatgpt-account-id", "account-2")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(metadata.load(Ordering::Relaxed), 2);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"accounts": [
            {"id": "account-1", "workspace_backend_origin": "NO_CONSTRAINT", "account_routing_override": "NO_CONSTRAINT", "name": "Workspace"},
            {"id": "account-2", "workspace_backend_origin": "NO_CONSTRAINT", "account_routing_override": "NO_CONSTRAINT"}
        ]})
    );
    let response = client
        .post(format!("{base}/backend-api/codex/responses?client=fixture"))
        .bearer_auth(&turn)
        .header("x-openai-account-routing-override", "us")
        .body(r#"{"background":false}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().await.unwrap(), "routed");
    assert_eq!(metadata.load(Ordering::Relaxed), 3);
    let (request, upload) = received.try_recv().unwrap();
    assert_eq!(
        request.uri.path_and_query().unwrap().as_str(),
        "/backend-api/codex/responses?client=fixture"
    );
    assert_eq!(request.headers["authorization"], "Bearer codex-new");
    assert_eq!(request.headers["chatgpt-account-id"], "account-1");
    assert_eq!(
        request.headers["x-openai-account-routing-override"],
        "us_cr"
    );
    assert_eq!(upload, r#"{"background":false}"#);
}

pub(super) fn seed(access: &str, refresh: &str, expires_at: i64) -> Value {
    json!({"access_token": access, "refresh_token": refresh, "expires_at": expires_at})
}

pub(super) fn rotation(access: &str, refresh: &str) -> Value {
    json!({"access_token": access, "refresh_token": refresh, "expires_in": 3600})
}
