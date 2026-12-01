//! Signed GitHub credentials over the gateway's HTTP boundary.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::{Json, Router};
use runner_protocol::sensitive::SensitiveString;
use runner_sidecar::git::client::Client;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::assert_error;
use super::oauth_tests::{rotation, seed};
use super::support::{Server, api_key_logins, client, gateway, private_file, token};

#[tokio::test]
async fn github_serves_only_the_signed_login_and_coalesces_expired_refreshes() {
    let dir = TempDir::new().unwrap();
    private_file(
        &dir.path().join("git.json"),
        seed("git-old", "gh-refresh-old", 0).to_string(),
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let upstream = Server::start(Router::new().fallback({
        let calls = calls.clone();
        move |request: Request| {
            let calls = calls.clone();
            async move {
                let request: Value =
                    serde_json::from_slice(&to_bytes(request.into_body(), 8192).await.unwrap())
                        .unwrap();
                calls.fetch_add(1, Ordering::Relaxed);
                assert_eq!(request["client_secret"], "gh-client-secret");
                assert_eq!(request["refresh_token"], "gh-refresh-old");
                Json(rotation("git-fresh", "gh-refresh-new"))
            }
        }
    }))
    .await;
    let settings = format!(
        "{}
[[github_logins]]
id = 'git-login'
token_file = 'git.json'
client_id = 'gh-client'
client_secret = 'gh-client-secret'
refresh_url = '{}/refresh'
",
        api_key_logins(&upstream.url()),
        upstream.url()
    );
    let sidecar = gateway(&dir, &settings).await;
    let access = format!("{}/v1/git/credential", sidecar.url());
    let client = client();
    let turn_without_git = SensitiveString::new(token("sk-", "codex", "codex-key", None));
    let relay = Client::new().unwrap();
    assert_eq!(
        relay.request(&access, &turn_without_git).await.unwrap(),
        None
    );
    let wrong_login = token("sk-", "codex", "claude-key", Some("git-login"));
    let response = client
        .post(&access)
        .bearer_auth(wrong_login)
        .send()
        .await
        .unwrap();
    assert_error(
        response,
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "Git model login",
    )
    .await;
    let unknown_github_login = token("sk-", "codex", "codex-key", Some("missing-git-login"));
    let response = client
        .post(&access)
        .bearer_auth(unknown_github_login)
        .send()
        .await
        .unwrap();
    assert_error(
        response,
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "unknown GitHub login",
    )
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let claude = token("sk-ant-api-", "claude", "claude-key", Some("git-login"));
    let codex = token("sk-", "codex", "codex-key", Some("git-login"));
    let (left, right) = tokio::join!(
        client.post(&access).bearer_auth(claude).send(),
        client.post(&access).bearer_auth(codex).send()
    );
    for response in [left.unwrap(), right.unwrap()] {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({"token": "git-fresh"})
        );
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let turn = SensitiveString::new(token("sk-", "codex", "codex-key", Some("git-login")));
    let localhost_access = format!("{}/v1/git/credential", sidecar.localhost_url());
    assert_eq!(
        relay.request(&localhost_access, &turn).await.ok(),
        Some(Some(SensitiveString::new("git-fresh")))
    );
}
