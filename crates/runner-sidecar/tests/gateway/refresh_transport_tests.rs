//! Refresh transport failures leave the login available for future requests.

use std::future::pending;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use reqwest::Url;
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;
use runner_sidecar::logins::ModelCredential;
use tokio::net::TcpSocket;
use tokio::sync::oneshot;
use tokio::time::{advance, pause, resume, timeout};

use super::assert_error;
use super::store_login_tests::claude_request;
use super::support::stores::{MemoryLogins, MemoryRevocations, embedded, oauth_login, turn};
use super::support::{Server, client};

#[tokio::test]
async fn refresh_connection_failure_and_timeout_do_not_report_a_refusal() {
    let unlistened = TcpSocket::new_v4().unwrap();
    unlistened.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let (started, arrived) = oneshot::channel();
    let started = Arc::new(Mutex::new(Some(started)));
    let upstream = Server::start(Router::new().route(
        "/refresh",
        post(move || {
            let started = started.lock().unwrap().take().unwrap();
            async move {
                started.send(()).unwrap();
                pending::<StatusCode>().await
            }
        }),
    ))
    .await;
    let logins = Arc::new(MemoryLogins::default());
    let login = oauth_login(&upstream, 0);
    let mut disconnected = login.clone();
    let ModelCredential::OAuth { refresh_url, .. } = &mut disconnected.credential else {
        panic!("expected an OAuth login");
    };
    *refresh_url = Some(
        Url::parse(&format!(
            "http://{}/refresh",
            unlistened.local_addr().unwrap()
        ))
        .unwrap(),
    );
    logins.insert(disconnected);
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let client = client();
    let turn = turn(Agent::Claude, LoginKind::Token, "refresh-transport-error");
    let request = || claude_request(&client, &sidecar, &turn).send();

    let answer = timeout(Duration::from_secs(10), request())
        .await
        .unwrap()
        .unwrap();
    assert_error(
        answer,
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "connection refused",
    )
    .await;

    logins.insert(login);
    let mut request = pin!(request());
    tokio::select! {
        ready = timeout(Duration::from_secs(10), arrived) => {
            ready.expect("the token endpoint did not get the request").unwrap();
        }
        _ = &mut request => panic!("the request completed before the token endpoint read it"),
    }
    pause();
    advance(Duration::from_secs(30)).await;
    resume();
    let answer = timeout(Duration::from_secs(10), request)
        .await
        .unwrap()
        .unwrap();
    assert_error(
        answer,
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "refresh timeout",
    )
    .await;
    sidecar.stop().await;
    gateway.finish().await;
    logins.assert_refusals(&[], "refresh transport failures");
}
