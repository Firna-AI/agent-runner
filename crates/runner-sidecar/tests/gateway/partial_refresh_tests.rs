//! Preserve refresh credentials when a provider rotates an unusable access grant.

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::IntoResponse as _;
use axum::{Json, Router};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::assert_error;
use super::oauth_tests::{rotation, seed};
use super::support::{Server, client, gateway, private_file, token};

#[tokio::test]
async fn refresh_rotation_survives_an_unusable_access_grant() {
    let dir = TempDir::new().unwrap();
    let saved = dir.path().join("claude.json");
    private_file(&saved, seed("old-access", "old-refresh", 0).to_string());
    let upstream = Server::start(Router::new().fallback(|request: Request| async move {
        match request.uri().path() {
            "/refresh" => {
                let body = axum::body::to_bytes(request.into_body(), 8192)
                    .await
                    .unwrap();
                let grant: Value = serde_json::from_slice(&body).unwrap();
                match grant["refresh_token"].as_str() {
                    Some("old-refresh") => {
                        Json(json!({"refresh_token": "rotated-refresh", "access_token": "unusable-access"}))
                            .into_response()
                    }
                    Some("rotated-refresh") => {
                        Json(rotation("current-access", "current-refresh")).into_response()
                    }
                    _ => StatusCode::FORBIDDEN.into_response(),
                }
            }
            "/v1/messages" => {
                assert_eq!(request.headers()["authorization"], "Bearer current-access");
                StatusCode::OK.into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }))
    .await;
    let sidecar = gateway(
        &dir,
        &format!(
            "
[[logins]]
id = 'claude'
agent = 'claude'
kind = 'token'
token_file = 'claude.json'
refresh_url = '{0}/refresh'
upstream = '{0}'
",
            upstream.url()
        ),
    )
    .await;
    let turn = token("sk-ant-oat01-", "claude", "claude", None);
    let client = client();
    let request = || {
        client
            .post(format!("{}/v1/model/claude/v1/messages", sidecar.url()))
            .bearer_auth(&turn)
            .header("user-agent", "claude-cli/test")
            .header("anthropic-beta", "claude-code-20250219")
            .body("{}")
    };
    let response = request().send().await.unwrap();
    assert_error(
        response,
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "partial grant",
    )
    .await;
    let login: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    assert_eq!(login["refresh_token"], "rotated-refresh");
    assert_eq!(login["expires_at"], 0);
    assert_eq!(request().send().await.unwrap().status(), StatusCode::OK);
}
