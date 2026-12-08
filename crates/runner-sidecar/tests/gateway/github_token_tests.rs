//! GitHub tokens that an embedding server asks of the gateway outside a turn.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::http::StatusCode;
use axum::response::IntoResponse as _;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::Timestamp;
use runner_sidecar::error::LoginUnavailable;
use runner_sidecar::logins::{GitHubLogin, LoginStore as _};
use tokio::sync::mpsc;

use super::oauth_tests::rotation;
use super::refresh_refusal_tests::provider;
use super::support::Server;
use super::support::stores::{LOGIN, MemoryLogins, MemoryRevocations, embedded, github_login};

#[tokio::test]
async fn an_expiring_github_login_is_refreshed_saved_and_returned() {
    let (upstream, mut calls) = token_endpoint().await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert_github(LOGIN, expiring(github_login(&upstream)));
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));

    let token = gateway.github_token(LOGIN).await;
    let saved = logins.github_login(LOGIN).await.unwrap().unwrap().tokens;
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
    let logins = Arc::new(MemoryLogins::default());
    logins.insert_github(LOGIN, github_login(&upstream));
    let gateway = embedded(logins, Arc::new(MemoryRevocations::default()));

    let token = gateway.github_token("missing-git-login").await;
    gateway.finish().await;

    assert!(matches!(token, Err(LoginUnavailable)), "{token:?}");
    assert_eq!(calls.try_recv(), Err(mpsc::error::TryRecvError::Empty));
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

/// Move the expiry to 30 seconds from now, inside the 60-second window in
/// which the gateway refreshes a login before it expires.
fn expiring(mut login: GitHubLogin) -> GitHubLogin {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = i64::try_from(now.as_millis()).unwrap();
    login.tokens.expires_at = Timestamp::from_millis(now + 30_000).unwrap();
    login
}
