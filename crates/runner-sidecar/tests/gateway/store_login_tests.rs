//! Model requests and OAuth exchanges against an embedded login store.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse as _;
use axum::{Json, Router};
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_sidecar::logins::ModelCredential;
use serde_json::Value;
use tokio::sync::mpsc;

use super::assert_error;
use super::oauth_tests::rotation;
use super::support::stores::{
    MemoryLogins, MemoryRevocations, api_login, codex_request, embedded, oauth_login, turn,
};
use super::support::{OPENAI_KEY, Server, client};

#[tokio::test]
async fn rotation_is_saved_before_the_new_access_token_reaches_the_upstream() {
    let logins = Arc::new(MemoryLogins::default());
    let (observed, mut requests) = mpsc::unbounded_channel();
    let upstream = Server::start(Router::new().fallback({
        let logins = logins.clone();
        move |request: Request| {
            let logins = logins.clone();
            let observed = observed.clone();
            async move {
                match request.uri().path() {
                    "/refresh" => Json(rotation("fresh-access", "rotated-refresh")).into_response(),
                    "/v1/messages" => {
                        observed
                            .send((
                                request.headers()[header::AUTHORIZATION].clone(),
                                logins.saved_tokens().refresh_token,
                            ))
                            .unwrap();
                        StatusCode::OK.into_response()
                    }
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        }
    }))
    .await;
    logins.insert(oauth_login(&upstream, 0));
    let gateway = embedded(logins, Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "rotate");

    let response = claude_request(&client(), &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let (authorization, saved_refresh) = requests.try_recv().unwrap();
    assert_eq!(authorization, "Bearer fresh-access");
    assert_eq!(saved_refresh, SensitiveString::new("rotated-refresh"));
}

#[tokio::test]
async fn added_logins_work_and_removed_logins_are_refused() {
    let upstream = Server::start(Router::new().fallback(|request: Request| async move {
        match request.headers()[header::AUTHORIZATION].to_str().unwrap() {
            value if value == format!("Bearer {OPENAI_KEY}") => StatusCode::OK,
            "Bearer replacement-key" => StatusCode::ACCEPTED,
            _ => StatusCode::UNAUTHORIZED,
        }
    }))
    .await;
    let logins = Arc::new(MemoryLogins::default());
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    assert_eq!(gateway.listen(), None);
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Codex, LoginKind::ApiKey, "live-login");
    let client = client();
    let model = || codex_request(&client, &sidecar, &turn).send();

    assert_error(
        model().await.unwrap(),
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "absent login",
    )
    .await;
    logins.insert(api_login(&upstream));
    assert_eq!(model().await.unwrap().status(), StatusCode::OK);
    let mut replacement = api_login(&upstream);
    replacement.credential = ModelCredential::ApiKey(SensitiveString::new("replacement-key"));
    logins.insert(replacement);
    assert_eq!(model().await.unwrap().status(), StatusCode::ACCEPTED);
    let mut invalid = api_login(&upstream);
    invalid.credential = ModelCredential::ApiKey(SensitiveString::new("invalid key"));
    logins.insert(invalid);
    assert_error(
        model().await.unwrap(),
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "invalid stored credential",
    )
    .await;
    logins.remove();
    assert_error(
        model().await.unwrap(),
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "removed login",
    )
    .await;
    logins.unavailable.store(true, Ordering::Relaxed);
    assert_error(
        model().await.unwrap(),
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "failed store read",
    )
    .await;
}

#[tokio::test]
async fn two_gateways_sharing_an_expired_login_refresh_once() {
    let logins = Arc::new(MemoryLogins::rendezvous_on_lock());
    let refreshes = Arc::new(AtomicUsize::new(0));
    let (observed, mut requests) = mpsc::unbounded_channel();
    let upstream = Server::start(Router::new().fallback({
        let refreshes = refreshes.clone();
        move |request: Request| {
            let refreshes = refreshes.clone();
            let observed = observed.clone();
            async move {
                match request.uri().path() {
                    "/refresh" => {
                        let call = refreshes.fetch_add(1, Ordering::Relaxed);
                        let body = to_bytes(request.into_body(), 8192).await.unwrap();
                        let grant: Value = serde_json::from_slice(&body).unwrap();
                        if call == 0 && grant["refresh_token"] == "old-refresh" {
                            Json(rotation("fresh-access", "rotated-refresh")).into_response()
                        } else {
                            StatusCode::UNAUTHORIZED.into_response()
                        }
                    }
                    "/v1/messages" => {
                        observed
                            .send(request.headers()[header::AUTHORIZATION].clone())
                            .unwrap();
                        StatusCode::OK.into_response()
                    }
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        }
    }))
    .await;
    logins.insert(oauth_login(&upstream, 0));
    let revocations = Arc::new(MemoryRevocations::default());
    let left = Server::start(embedded(logins.clone(), revocations.clone()).router()).await;
    let right = Server::start(embedded(logins.clone(), revocations).router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "shared-login");
    let client = client();

    let (left, right) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(
            claude_request(&client, &left, &turn).send(),
            claude_request(&client, &right, &turn).send(),
        )
    })
    .await
    .expect("the gateways did not complete their requests");
    assert_eq!(refreshes.load(Ordering::Relaxed), 1);
    assert_eq!(left.unwrap().status(), StatusCode::OK);
    assert_eq!(right.unwrap().status(), StatusCode::OK);
    assert_eq!(
        logins.saved_tokens().refresh_token,
        SensitiveString::new("rotated-refresh")
    );
    assert_eq!(
        [requests.try_recv().unwrap(), requests.try_recv().unwrap()],
        ["Bearer fresh-access", "Bearer fresh-access"]
    );
}

pub(super) fn claude_request(
    client: &reqwest::Client,
    sidecar: &Server,
    turn: &SensitiveString,
) -> reqwest::RequestBuilder {
    client
        .post(format!("{}/v1/model/claude/v1/messages", sidecar.url()))
        .bearer_auth(turn.expose())
        .header("user-agent", "claude-cli/test")
        .header("anthropic-beta", "claude-code-20250219")
        .body("{}")
}
