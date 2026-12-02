//! Revocation decisions shared by gateways and looked up by turn ID.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;

use super::assert_error;
use super::support::stores::{
    MemoryLogins, MemoryRevocations, api_login, codex_request, embedded, turn,
};
use super::support::{Server, client};

#[tokio::test]
async fn finish_waits_for_a_revocation_after_the_request_disconnects() {
    let upstream = Server::start(Router::new().fallback(|| async { StatusCode::OK })).await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(api_login(&upstream));
    let revocations = Arc::new(MemoryRevocations::default());
    let (started, commit) = revocations.hold_next_revoke();
    let verifier = Server::start(embedded(logins.clone(), revocations.clone()).router()).await;
    let gateway = embedded(logins, revocations);
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Codex, LoginKind::ApiKey, "disconnected");
    let client = client();
    #[expect(
        clippy::disallowed_methods,
        reason = "the test sends a client request beside the gateway"
    )]
    let request = tokio::spawn(
        client
            .post(format!("{}/v1/turn/revoke", sidecar.url()))
            .bearer_auth(turn.expose())
            .send(),
    );
    tokio::time::timeout(Duration::from_secs(10), started)
        .await
        .unwrap()
        .unwrap();
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(10), sidecar.stop())
        .await
        .unwrap();

    let finished = gateway.finish();
    tokio::pin!(finished);
    assert!(
        futures_util::poll!(&mut finished).is_pending(),
        "finish returned before the revocation committed"
    );
    commit.send(()).unwrap();
    finished.await;

    assert_error(
        codex_request(&client, &verifier, &turn)
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "completed revocation after disconnect",
    )
    .await;
}

#[tokio::test]
async fn revocation_on_one_gateway_refuses_access_on_another() {
    let upstream = Server::start(Router::new().fallback(|| async { StatusCode::OK })).await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(api_login(&upstream));
    let revocations = Arc::new(MemoryRevocations::default());
    let left = Server::start(embedded(logins.clone(), revocations.clone()).router()).await;
    let right = Server::start(embedded(logins, revocations.clone()).router()).await;
    let client = client();
    let revoked = turn(Agent::Codex, LoginKind::ApiKey, "revoked");
    let other = turn(Agent::Codex, LoginKind::ApiKey, "other");
    let revoke_url = format!("{}/v1/turn/revoke", left.url());
    let git_url = format!("{}/v1/git/credential", right.url());

    assert_eq!(
        codex_request(&client, &right, &revoked)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let response = client
        .post(&revoke_url)
        .bearer_auth(revoked.expose())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    assert_error(
        codex_request(&client, &right, &revoked)
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "revoked model request on the second gateway",
    )
    .await;
    assert_error(
        client
            .post(&git_url)
            .bearer_auth(revoked.expose())
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "revoked Git request on the second gateway",
    )
    .await;
    assert_eq!(
        codex_request(&client, &right, &other)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    revocations.unavailable.store(true, Ordering::Relaxed);
    assert_error(
        codex_request(&client, &right, &other).send().await.unwrap(),
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "failed revocation check",
    )
    .await;
    assert_error(
        client
            .post(&revoke_url)
            .bearer_auth(other.expose())
            .send()
            .await
            .unwrap(),
        StatusCode::SERVICE_UNAVAILABLE,
        "revocation_unavailable",
        "failed revocation save",
    )
    .await;
}

#[tokio::test]
async fn a_turn_ended_in_the_store_is_refused_but_other_turns_pass() {
    let upstream = Server::start(Router::new().fallback(|| async { StatusCode::OK })).await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(api_login(&upstream));
    let revocations = Arc::new(MemoryRevocations::default());
    let sidecar = Server::start(embedded(logins, revocations.clone()).router()).await;
    let client = client();
    let ended = turn(Agent::Codex, LoginKind::ApiKey, "ended");
    let active = turn(Agent::Codex, LoginKind::ApiKey, "active");
    revocations.end("ended");

    assert_error(
        codex_request(&client, &sidecar, &ended)
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
        "turn_token_invalid",
        "ended turn",
    )
    .await;
    assert_eq!(
        codex_request(&client, &sidecar, &active)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
}
