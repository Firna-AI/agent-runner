//! Idle OAuth refresh and orderly shutdown of the gateway server.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{Json, Router};
use runner_sidecar::Gateway;
use runner_sidecar::error::Error;
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use super::oauth_tests::{rotation, seed};
use super::support::{Server, gateway_settings, load_gateway, private_file};

#[tokio::test]
async fn invalid_oauth_metadata_is_reported_before_the_missing_credential_file() {
    for (case, settings) in [
        (
            "model client ID",
            "
[[logins]]
id = 'invalid'
agent = 'claude'
kind = 'token'
client_id = ''
token_file = 'missing.json'
",
        ),
        (
            "GitHub client secret",
            "
[[github_logins]]
id = 'invalid'
client_id = 'test-client'
client_secret = ''
token_file = 'missing.json'
",
        ),
    ] {
        let dir = TempDir::new().unwrap();
        let path = gateway_settings(&dir, settings);
        assert!(
            matches!(Gateway::load(&path).await, Err(Error::Settings)),
            "{case}"
        );
    }
}

#[tokio::test]
async fn an_empty_oauth_token_in_a_credential_file_reports_a_store_error() {
    let dir = TempDir::new().unwrap();
    private_file(
        &dir.path().join("claude.json"),
        seed("", "initial-refresh", 0).to_string(),
    );
    let path = gateway_settings(
        &dir,
        "
[[logins]]
id = 'invalid'
agent = 'claude'
kind = 'token'
token_file = 'claude.json'
",
    );
    assert!(matches!(Gateway::load(&path).await, Err(Error::Store)));
}

#[tokio::test]
async fn an_idle_gateway_renews_expired_logins_and_saves_during_shutdown() {
    let dir = TempDir::new().unwrap();
    let saved = dir.path().join("claude.json");
    private_file(&saved, seed("initial", "initial-refresh", 0).to_string());
    let (called, refresh_requested) = oneshot::channel::<()>();
    let called = Arc::new(Mutex::new(Some(called)));
    let upstream = Server::start(Router::new().fallback(move || {
        let called = called.clone();
        async move {
            called.lock().unwrap().take().unwrap().send(()).unwrap();
            Json(rotation("fresh", "rotated"))
        }
    }))
    .await;
    let gateway = load_gateway(
        &dir,
        &format!(
            "
[[logins]]
id = 'idle'
agent = 'claude'
kind = 'token'
token_file = 'claude.json'
refresh_url = '{}/refresh'
",
            upstream.url()
        ),
    )
    .await;
    let listener = TcpListener::bind(gateway.listen().unwrap()).await.unwrap();
    let (stop, shutdown) = oneshot::channel();
    #[expect(
        clippy::disallowed_methods,
        reason = "the test serves the gateway itself, outside any gateway tracker"
    )]
    let running = tokio::spawn(gateway.serve(listener, async {
        let _ = shutdown.await;
    }));
    tokio::time::timeout(Duration::from_secs(5), refresh_requested)
        .await
        .unwrap()
        .unwrap();
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let login: Value = serde_json::from_slice(&std::fs::read(saved).unwrap()).unwrap();
    assert_eq!(login["refresh_token"], "rotated");
}
