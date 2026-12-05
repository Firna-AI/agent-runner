//! Reject a previously refused access token even when the store restores it.

use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse as _;
use axum::{Json, Router};
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use tokio::sync::mpsc;

use super::assert_error;
use super::oauth_tests::rotation;
use super::store_login_tests::claude_request;
use super::support::stores::{MemoryLogins, MemoryRevocations, embedded, oauth_login, turn};
use super::support::{FUTURE, Server, client};

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Refresh,
    Model(HeaderValue),
}

#[tokio::test]
async fn restoring_a_rejected_token_refreshes_before_forwarding_again() {
    let (upstream, mut calls) = provider("fresh-access").await;
    let logins = Arc::new(MemoryLogins::default());
    let initial = oauth_login(&upstream, FUTURE);
    logins.insert(initial.clone());
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "restored-rejection");
    let client = client();

    assert_error(
        claude_request(&client, &sidecar, &turn)
            .send()
            .await
            .unwrap(),
        StatusCode::BAD_GATEWAY,
        "model_upstream_unavailable",
        "first provider rejection",
    )
    .await;
    assert_eq!(
        calls.try_recv().unwrap(),
        Call::Model(HeaderValue::from_static("Bearer old-access"))
    );
    assert_eq!(calls.try_recv().unwrap(), Call::Refresh);

    logins.insert(initial);
    let answer = claude_request(&client, &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(calls.try_recv().unwrap(), Call::Refresh);
    assert_eq!(
        calls.try_recv().unwrap(),
        Call::Model(HeaderValue::from_static("Bearer fresh-access"))
    );
    assert!(matches!(
        calls.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    sidecar.stop().await;
    gateway.finish().await;
    logins.assert_refusals(&[], "first OAuth 401 followed by a working refresh");
}

#[tokio::test]
async fn refresh_saves_the_new_refresh_token_but_refuses_the_same_rejected_access() {
    let (upstream, mut calls) = provider("old-access").await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(oauth_login(&upstream, FUTURE));
    let sidecar =
        Server::start(embedded(logins.clone(), Arc::new(MemoryRevocations::default())).router())
            .await;
    let turn = turn(Agent::Claude, LoginKind::Token, "identical-rejection");

    assert_error(
        claude_request(&client(), &sidecar, &turn)
            .send()
            .await
            .unwrap(),
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "provider returned the rejected access token",
    )
    .await;
    assert_eq!(
        logins.saved_tokens().refresh_token,
        SensitiveString::new("rotated-refresh")
    );
    assert_eq!(
        calls.try_recv().unwrap(),
        Call::Model(HeaderValue::from_static("Bearer old-access"))
    );
    assert_eq!(calls.try_recv().unwrap(), Call::Refresh);
    assert!(matches!(
        calls.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
}

async fn provider(access: &'static str) -> (Server, mpsc::UnboundedReceiver<Call>) {
    let (calls, observed) = mpsc::unbounded_channel();
    let upstream = Server::start(Router::new().fallback(move |request: Request| {
        let calls = calls.clone();
        async move {
            match request.uri().path() {
                "/refresh" => {
                    calls.send(Call::Refresh).unwrap();
                    Json(rotation(access, "rotated-refresh")).into_response()
                }
                "/v1/messages" => {
                    let authorization = request.headers()[header::AUTHORIZATION].clone();
                    let rejected = authorization == "Bearer old-access";
                    calls.send(Call::Model(authorization)).unwrap();
                    if rejected {
                        StatusCode::UNAUTHORIZED
                    } else {
                        StatusCode::OK
                    }
                    .into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }))
    .await;
    (upstream, observed)
}
