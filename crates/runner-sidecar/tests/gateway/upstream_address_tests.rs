//! The embedded gateway connects only to permitted upstream addresses.

use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::IntoResponse as _;
use axum::{Json, Router};
use reqwest::Url;
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_sidecar::logins::{ModelCredential, ModelLogin};
use tokio::net::TcpSocket;

use super::assert_error;
use super::oauth_tests::rotation;
use super::store_login_tests::claude_request;
use super::support::stores::{
    MemoryLogins, MemoryRevocations, api_login, codex_request, embedded, embedded_without_loopback,
    oauth_login, turn,
};
use super::support::{OPENAI_KEY, Server, client};

const REFUSED: &str = r#"{"type":"error","error":{"type":"permission_error","code":"model_upstream_refused","message":"The gateway may not connect to the model upstream."}}"#;

#[tokio::test]
async fn loopback_upstream_is_refused_unless_the_switch_permits_it() {
    let (upstream, calls) = recording_upstream().await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(api_login(&upstream));
    let refusing = Server::start(embedded_without_loopback(logins.clone()).router()).await;
    let revocations = Arc::new(MemoryRevocations::default());
    let permitting = Server::start(embedded(logins, revocations).router()).await;
    let turn = turn(Agent::Codex, LoginKind::ApiKey, "loopback-upstream");
    let client = client();

    let answer = codex_request(&client, &refusing, &turn)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    assert_eq!(answer.text().await.unwrap(), REFUSED);
    assert_eq!(*calls.lock().unwrap(), Vec::<String>::new());

    let answer = codex_request(&client, &permitting, &turn)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(*calls.lock().unwrap(), ["/responses"]);
}

#[tokio::test]
async fn permitted_upstream_that_does_not_listen_is_unavailable() {
    let unlistened = TcpSocket::new_v4().unwrap();
    unlistened.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let upstream = format!("http://{}", unlistened.local_addr().unwrap());
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(ModelLogin {
        agent: Agent::Codex,
        upstream: Some(Url::parse(&upstream).unwrap()),
        credential: ModelCredential::ApiKey(SensitiveString::new(OPENAI_KEY)),
    });
    let gateway = embedded(logins, Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Codex, LoginKind::ApiKey, "unlistened-upstream");

    let answer = codex_request(&client(), &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_error(
        answer,
        StatusCode::BAD_GATEWAY,
        "model_upstream_unavailable",
        "unlistened upstream",
    )
    .await;
}

#[tokio::test]
async fn upstream_name_that_resolves_to_loopback_is_refused() {
    let (upstream, calls) = recording_upstream().await;
    let mut base = Url::parse(&upstream.localhost_url()).unwrap();
    base.set_scheme("https").unwrap();
    let mut login = api_login(&upstream);
    login.upstream = Some(base);
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(login);
    let sidecar = Server::start(embedded_without_loopback(logins).router()).await;
    let turn = turn(Agent::Codex, LoginKind::ApiKey, "localhost-upstream");

    let answer = codex_request(&client(), &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_error(
        answer,
        StatusCode::FORBIDDEN,
        "model_upstream_refused",
        "https://localhost",
    )
    .await;
    assert_eq!(*calls.lock().unwrap(), Vec::<String>::new());
}

#[tokio::test]
async fn token_endpoint_on_a_loopback_literal_makes_the_login_unavailable() {
    let (upstream, calls) = recording_upstream().await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(oauth_login(&upstream, 0));
    let gateway = embedded_without_loopback(logins.clone());
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "loopback-token-endpoint");

    let answer = claude_request(&client(), &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_error(
        answer,
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "loopback token endpoint",
    )
    .await;
    sidecar.stop().await;
    gateway.finish().await;
    assert_eq!(*calls.lock().unwrap(), Vec::<String>::new());
    logins.assert_refusals(&[], "loopback token endpoint");
}

/// A loopback upstream that records the path of each request. Its token
/// endpoint grants a rotation, and its other routes answer 200.
async fn recording_upstream() -> (Server, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let upstream = Server::start(Router::new().fallback({
        let calls = calls.clone();
        move |request: Request| {
            let path = request.uri().path().to_owned();
            calls.lock().unwrap().push(path.clone());
            async move {
                if path == "/refresh" {
                    Json(rotation("fresh-access", "rotated-refresh")).into_response()
                } else {
                    StatusCode::OK.into_response()
                }
            }
        }
    }))
    .await;
    (upstream, calls)
}
