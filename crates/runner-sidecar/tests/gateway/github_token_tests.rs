//! GitHub tokens that an embedding server asks of the gateway outside a turn.

use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::http::StatusCode;
use axum::response::IntoResponse as _;
use runner_protocol::sensitive::SensitiveString;
use runner_sidecar::Gateway;
use runner_sidecar::error::LoginUnavailable;
use runner_sidecar::logins::Tokens;
use tempfile::TempDir;
use tokio::sync::mpsc;

use super::oauth_tests::{rotation, seed};
use super::refresh_refusal_tests::provider;
use super::support::{Server, load_gateway, private_file};

const GITHUB_LOGIN: &str = "git-login";
const TOKEN_FILE: &str = "git.json";

#[tokio::test]
async fn an_expiring_github_login_is_refreshed_saved_and_returned() {
    let (upstream, mut calls) = token_endpoint().await;
    let dir = TempDir::new().unwrap();
    let gateway = github_gateway(&dir, &upstream, thirty_seconds_from_now()).await;

    let token = gateway.github_token(GITHUB_LOGIN).await;
    let saved: Tokens =
        serde_json::from_slice(&std::fs::read(dir.path().join(TOKEN_FILE)).unwrap()).unwrap();
    gateway.finish().await;

    assert_eq!(
        token.as_ref().ok().map(SensitiveString::expose),
        Some("fresh-git-access")
    );
    assert_eq!(saved.access_token.expose(), "fresh-git-access");
    assert_eq!(saved.refresh_token.expose(), "fresh-git-refresh");
    assert_eq!(calls.try_recv().as_deref(), Ok("/git-refresh"));
    assert_eq!(calls.try_recv(), Err(mpsc::error::TryRecvError::Empty));
}

#[tokio::test]
async fn an_unknown_github_login_is_unavailable_with_no_refresh_call() {
    let (upstream, mut calls) = token_endpoint().await;
    let dir = TempDir::new().unwrap();
    let gateway = github_gateway(&dir, &upstream, 0).await;

    let token = gateway.github_token("missing-git-login").await;
    gateway.finish().await;

    assert!(matches!(token, Err(LoginUnavailable)), "{token:?}");
    assert_eq!(calls.try_recv(), Err(mpsc::error::TryRecvError::Empty));
}

/// Load a gateway from TOML settings with one GitHub login. Its private
/// token file holds old tokens that expire at `expires_at`, and its token
/// endpoint is `/git-refresh` on `upstream`.
async fn github_gateway(dir: &TempDir, upstream: &Server, expires_at: i64) -> Gateway {
    private_file(
        &dir.path().join(TOKEN_FILE),
        seed("old-git-access", "old-git-refresh", expires_at).to_string(),
    );
    load_gateway(
        dir,
        &format!(
            "
[[github_logins]]
id = '{GITHUB_LOGIN}'
token_file = '{TOKEN_FILE}'
client_id = 'gh-client'
client_secret = 'gh-client-secret'
refresh_url = '{}/git-refresh'
",
            upstream.url()
        ),
    )
    .await
}

/// A token endpoint that answers one refresh with new tokens and records
/// the path of each call.
async fn token_endpoint() -> (Server, mpsc::UnboundedReceiver<String>) {
    provider(
        Json(rotation("fresh-git-access", "fresh-git-refresh")).into_response(),
        StatusCode::OK,
    )
    .await
}

/// Unix milliseconds 30 seconds from now, inside the 60-second window in
/// which the gateway refreshes a login before it expires.
fn thirty_seconds_from_now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(now.as_millis()).unwrap() + 30_000
}
