//! The body size limit applies only to unsuccessful exchanges.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::StatusCode;
use axum::response::IntoResponse as _;
use futures_util::stream;
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;
use tokio::sync::mpsc;

use super::refresh_refusal_tests::{BAD_GRANT, assert_model_refresh_failure, provider};
use super::store_login_tests::claude_request;
use super::support::stores::{MemoryLogins, MemoryRevocations, embedded, oauth_login, turn};
use super::support::{Server, client};

const BODY_LIMIT: usize = 65_536;

#[tokio::test]
async fn only_non_successful_refresh_bodies_have_a_read_limit() {
    let exact = padded(BAD_GRANT, BODY_LIMIT);
    let large = padded(BAD_GRANT, BODY_LIMIT + 1);
    let chunks = [
        Ok::<_, std::io::Error>(Bytes::from(exact.clone())),
        Ok(Bytes::from_static(b" ")),
    ];
    let streamed = Body::from_stream(stream::iter(chunks));
    for (case, status, body, refused) in [
        (
            "400 at the limit",
            StatusCode::BAD_REQUEST,
            Body::from(exact),
            true,
        ),
        (
            "400 over the limit with a length",
            StatusCode::BAD_REQUEST,
            Body::from(large.clone()),
            false,
        ),
        (
            "400 over the limit without a length",
            StatusCode::BAD_REQUEST,
            streamed,
            false,
        ),
        (
            "200 over the limit with a bad grant",
            StatusCode::OK,
            Body::from(large),
            true,
        ),
    ] {
        assert_model_refresh_failure(case, (status, body).into_response(), false, refused).await;
    }

    let grant = padded(
        r#"{"access_token":"fresh-access","refresh_token":"fresh-refresh","expires_in":3600}"#,
        BODY_LIMIT + 1,
    );
    let (upstream, mut calls) = provider(grant.into_response(), StatusCode::OK).await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(oauth_login(&upstream, 0));
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "large-usable-grant");
    let answer = claude_request(&client(), &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_eq!(
        answer.status(),
        StatusCode::OK,
        "200 over the limit with a usable grant"
    );
    assert_eq!(answer.text().await.unwrap(), "Bearer fresh-access");
    sidecar.stop().await;
    gateway.finish().await;
    assert_eq!(calls.try_recv().unwrap(), "/refresh");
    assert_eq!(calls.try_recv().unwrap(), "/v1/messages");
    assert_eq!(calls.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    logins.assert_refusals(&[], "200 over the limit with a usable grant");
}

fn padded(json: &str, length: usize) -> String {
    let mut body = json.to_owned();
    body.extend(std::iter::repeat_n(' ', length - json.len()));
    body
}
