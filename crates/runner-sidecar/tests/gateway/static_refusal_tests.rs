//! Provider answers to model requests that use static credentials.

use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_sidecar::logins::{LoginId, LoginRefusal, ModelCredential};
use tokio::sync::mpsc;

use super::assert_error;
use super::store_login_tests::claude_request;
use super::support::stores::{
    FIXED_TOKEN, LOGIN, MemoryLogins, MemoryRevocations, api_login, codex_request, embedded,
    fixed_login, turn,
};
use super::support::{CLAUDE_KEY, OPENAI_KEY, Server, client};

#[tokio::test]
async fn fixed_token_401_reports_once_without_refresh_or_replay() {
    let (observed, mut requests) = mpsc::unbounded_channel();
    let upstream = Server::start(Router::new().fallback(move |request: Request| {
        let observed = observed.clone();
        async move {
            observed.send(request.uri().path().to_owned()).unwrap();
            StatusCode::UNAUTHORIZED
        }
    }))
    .await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(fixed_login(&upstream));
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "fixed-token-401");
    let answer = claude_request(&client(), &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_error(
        answer,
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "fixed token refused",
    )
    .await;
    sidecar.stop().await;
    gateway.finish().await;

    assert_eq!(requests.try_recv().unwrap(), "/v1/messages");
    assert_eq!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    assert_eq!(
        logins.lock_calls(),
        0,
        "fixed token asked for a rotation right"
    );
    logins.assert_refusals(
        &[(LoginId::Model(LOGIN.to_owned()), LoginRefusal::Unauthorized)],
        "fixed token refused",
    );
}

#[tokio::test]
async fn fixed_token_non_401_answer_passes_through_masked_without_report() {
    let upstream = Server::start(Router::new().fallback(|| async {
        (
            StatusCode::FORBIDDEN,
            [("request-id", FIXED_TOKEN)],
            FIXED_TOKEN,
        )
    }))
    .await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(fixed_login(&upstream));
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "fixed-token-403");
    let answer = claude_request(&client(), &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    assert_eq!(answer.headers()["request-id"], "[redacted]");
    assert_eq!(answer.text().await.unwrap(), "[redacted]");
    sidecar.stop().await;
    gateway.finish().await;
    logins.assert_refusals(&[], "fixed token upstream 403");
}

#[tokio::test]
async fn api_key_errors_pass_through_masked_and_only_401_reports() {
    let client = client();
    let unauthorized = [(LoginId::Model(LOGIN.to_owned()), LoginRefusal::Unauthorized)];
    let cases = [
        (
            "Claude 401",
            Agent::Claude,
            StatusCode::UNAUTHORIZED,
            unauthorized.as_slice(),
        ),
        (
            "Codex 401",
            Agent::Codex,
            StatusCode::UNAUTHORIZED,
            unauthorized.as_slice(),
        ),
        ("Codex 400", Agent::Codex, StatusCode::BAD_REQUEST, &[]),
        ("Codex 403", Agent::Codex, StatusCode::FORBIDDEN, &[]),
        (
            "Codex 429",
            Agent::Codex,
            StatusCode::TOO_MANY_REQUESTS,
            &[],
        ),
        (
            "Codex 503",
            Agent::Codex,
            StatusCode::SERVICE_UNAVAILABLE,
            &[],
        ),
    ];
    for (case, agent, status, expected) in cases {
        let key = match agent {
            Agent::Claude => CLAUDE_KEY,
            Agent::Codex => OPENAI_KEY,
        };
        let upstream = Server::start(
            Router::new().fallback(move || async move { (status, [("request-id", key)], key) }),
        )
        .await;
        let logins = Arc::new(MemoryLogins::default());
        let mut login = api_login(&upstream);
        login.agent = agent;
        login.credential = ModelCredential::ApiKey(SensitiveString::new(key));
        logins.insert(login);
        let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
        let sidecar = Server::start(gateway.router()).await;
        let turn = turn(agent, LoginKind::ApiKey, "api-key-error");
        let request = match agent {
            Agent::Claude => claude_request(&client, &sidecar, &turn),
            Agent::Codex => codex_request(&client, &sidecar, &turn),
        };
        let answer = request.send().await.unwrap();
        assert_eq!(answer.status(), status, "{case}");
        assert_eq!(answer.headers()["request-id"], "[redacted]", "{case}");
        assert_eq!(answer.text().await.unwrap(), "[redacted]", "{case}");
        sidecar.stop().await;
        gateway.finish().await;
        logins.assert_refusals(expected, case);
    }
}

#[tokio::test]
async fn finish_waits_for_a_refusal_report_after_the_request_returns() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let upstream =
            Server::start(Router::new().fallback(|| async { StatusCode::UNAUTHORIZED })).await;
        let logins = Arc::new(MemoryLogins::default());
        logins.insert(api_login(&upstream));
        let (started, release) = logins.hold_next_report();
        let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
        let sidecar = Server::start(gateway.router()).await;
        let turn = turn(Agent::Codex, LoginKind::ApiKey, "held-report");

        let answer = codex_request(&client(), &sidecar, &turn)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
        started.await.unwrap();
        sidecar.stop().await;
        let mut finish = pin!(gateway.finish());
        assert_eq!(
            futures_util::poll!(&mut finish),
            Poll::Pending,
            "finish returned before the store released the report"
        );
        release.send(()).expect("finish dropped the held report");
        finish.await;
        logins.assert_refusals(
            &[(LoginId::Model(LOGIN.to_owned()), LoginRefusal::Unauthorized)],
            "held report",
        );
    })
    .await
    .expect("the request or finish did not complete");
}
