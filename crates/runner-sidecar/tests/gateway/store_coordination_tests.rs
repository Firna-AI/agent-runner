//! Save failures and rotation wait boundaries across embedded gateways.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::post;
use axum::{Json, Router};
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_sidecar::logins::{LoginId, LoginStore};
use serde_json::Value;
use tokio::sync::oneshot::error::TryRecvError;

use super::assert_error;
use super::oauth_tests::rotation;
use super::store_login_tests::claude_request;
use super::support::stores::{
    LOGIN, MemoryLogins, MemoryRevocations, embedded, github_login, oauth_login, turn,
};
use super::support::{Server, client, token};

#[tokio::test]
async fn a_failed_save_retries_without_another_request_to_the_holder() {
    let refreshes = Arc::new(AtomicUsize::new(0));
    let upstream = Server::start(
        Router::new()
            .route(
                "/refresh",
                post({
                    let refreshes = refreshes.clone();
                    move || {
                        refreshes.fetch_add(1, Ordering::Relaxed);
                        async { Json(rotation("rotated-access", "rotated-refresh")) }
                    }
                }),
            )
            .fallback(model_uses_rotated_access),
    )
    .await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(oauth_login(&upstream, 0));
    let id = LoginId::Model(LOGIN.to_owned());
    logins.fail_next_save(id.clone());
    let (retrying, release_retry) = logins.hold_next_save(id.clone());
    let revocations = Arc::new(MemoryRevocations::default());
    let left = embedded(logins.clone(), revocations.clone());
    let left_server = Server::start(left.router()).await;
    let right_server = Server::start(embedded(logins.clone(), revocations).router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "retry");
    let client = client();

    assert_error(
        claude_request(&client, &left_server, &turn)
            .send()
            .await
            .unwrap(),
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "initial save failed",
    )
    .await;
    let (entered, _) = logins.notify_next_lock(id);
    #[expect(
        clippy::disallowed_methods,
        reason = "the test sends a client request beside the gateway"
    )]
    let request = tokio::spawn(claude_request(&client, &right_server, &turn).send());
    tokio::time::timeout(Duration::from_secs(10), entered)
        .await
        .unwrap()
        .unwrap();
    let retried = tokio::time::timeout(Duration::from_secs(10), retrying).await;
    assert!(
        matches!(retried, Ok(Ok(()))),
        "no retry was started by the holder"
    );
    let holder_reply = tokio::time::timeout(
        Duration::from_secs(10),
        claude_request(&client, &left_server, &turn).send(),
    )
    .await;
    assert_eq!(
        holder_reply
            .as_ref()
            .ok()
            .and_then(|reply| reply.as_ref().ok())
            .map(reqwest::Response::status),
        Some(StatusCode::FORBIDDEN),
        "the holder must refuse while its retry is blocked in the store",
    );
    assert_error(
        holder_reply.unwrap().unwrap(),
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "save retry is in progress",
    )
    .await;
    release_retry.send(()).unwrap();

    let response = request.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(refreshes.load(Ordering::Relaxed), 1);
    assert_eq!(
        logins.saved_tokens().refresh_token,
        SensitiveString::new("rotated-refresh")
    );
    left.finish().await;
}

#[tokio::test]
async fn waiting_for_a_held_rotation_right_returns_login_unavailable() {
    let upstream = Server::start(Router::new().fallback(model_uses_rotated_access)).await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(oauth_login(&upstream, 0));
    let id = LoginId::Model(LOGIN.to_owned());
    let _right = logins.lock_tokens(&id).await.unwrap();
    let sidecar =
        Server::start(embedded(logins.clone(), Arc::new(MemoryRevocations::default())).router())
            .await;
    let turn = turn(Agent::Claude, LoginKind::Token, "deadline");
    let (waiting, mut ended) = logins.notify_next_lock(id);
    #[expect(
        clippy::disallowed_methods,
        reason = "the test sends a client request beside the gateway"
    )]
    let request = tokio::spawn(claude_request(&client(), &sidecar, &turn).send());
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap();

    tokio::time::pause();
    assert_eq!(ended.try_recv(), Err(TryRecvError::Empty));
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(
        matches!(
            tokio::time::timeout(Duration::from_secs(1), ended).await,
            Ok(Ok(()))
        ),
        "the pending acquisition was not canceled at the deadline"
    );
    tokio::time::resume();

    assert_error(
        request.await.unwrap().unwrap(),
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "rotation wait deadline",
    )
    .await;
}

#[tokio::test]
async fn a_model_save_does_not_hold_the_github_rotation_with_the_same_name() {
    let upstream = Server::start(
        Router::new()
            .route(
                "/refresh",
                post(|| async { Json(rotation("rotated-access", "rotated-refresh")) }),
            )
            .route(
                "/git-refresh",
                post(|| async { Json(rotation("rotated-git-access", "rotated-git-refresh")) }),
            )
            .fallback(model_uses_rotated_access),
    )
    .await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert_model("shared", oauth_login(&upstream, 0));
    logins.insert_github("shared", github_login(&upstream));
    let (saving, release) = logins.hold_next_save(LoginId::Model("shared".to_owned()));
    let sidecar =
        Server::start(embedded(logins, Arc::new(MemoryRevocations::default())).router()).await;
    let turn = SensitiveString::new(token("sk-ant-oat01-", "claude", "shared", Some("shared")));
    let client = client();
    #[expect(
        clippy::disallowed_methods,
        reason = "the test sends a client request beside the gateway"
    )]
    let model = tokio::spawn(claude_request(&client, &sidecar, &turn).send());
    tokio::time::timeout(Duration::from_secs(10), saving)
        .await
        .unwrap()
        .unwrap();

    let response = tokio::time::timeout(
        Duration::from_secs(10),
        client
            .post(format!("{}/v1/git/credential", sidecar.url()))
            .bearer_auth(turn.expose())
            .send(),
    )
    .await;
    assert_eq!(
        response
            .as_ref()
            .ok()
            .and_then(|reply| reply.as_ref().ok())
            .map(reqwest::Response::status),
        Some(StatusCode::OK),
        "GitHub must finish while the model save is held",
    );
    let body: Value = response.unwrap().unwrap().json().await.unwrap();
    assert_eq!(body["token"], "rotated-git-access");

    release.send(()).unwrap();
    assert_eq!(model.await.unwrap().unwrap().status(), StatusCode::OK);
}

async fn model_uses_rotated_access(headers: HeaderMap) -> StatusCode {
    if headers[header::AUTHORIZATION] == "Bearer rotated-access" {
        StatusCode::OK
    } else {
        StatusCode::UNAUTHORIZED
    }
}
