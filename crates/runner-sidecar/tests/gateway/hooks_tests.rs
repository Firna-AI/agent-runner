//! The request hooks of a backend over loopback HTTP: the start call, its
//! refusals, and the end call of each answer.

use std::sync::Arc;

use axum::Router;
use axum::body::{Bytes, to_bytes};
use axum::extract::Request;
use axum::http::StatusCode;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::Timestamp;
use runner_sidecar::hooks::{RequestEnd, RequestRefusal, Route};
use runner_sidecar::logins::{GitHubLogin, Tokens};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;

use super::support::hooks::HookedGateway;
use super::support::stores::{LOGIN, MemoryLogins, api_login};
use super::support::usage::guarded;
use super::support::{FUTURE, Server, api_key_logins, client, token};

#[path = "hooks_drop_tests.rs"]
mod drop_tests;

const CLAUDE_JSON: &str = include_str!("../fixtures/usage/claude.json");
const MESSAGE: &str = r#"{"model":"claude-haiku-4-5","max_tokens":64,"messages":[]}"#;

type Received = mpsc::UnboundedReceiver<(String, Bytes)>;

#[tokio::test]
async fn refused_starts_get_their_answers_and_reach_no_upstream() {
    let (upstream, mut received) = recording_upstream(StatusCode::OK, "{}").await;
    let fixture = HookedGateway::load(&api_key_logins(&upstream.url())).await;
    for (refusal, status, kind, code) in [
        (
            RequestRefusal::Refused,
            StatusCode::FORBIDDEN,
            "permission_error",
            "request_refused",
        ),
        (
            RequestRefusal::Busy,
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_error",
            "request_busy",
        ),
        (
            RequestRefusal::Unavailable,
            StatusCode::SERVICE_UNAVAILABLE,
            "api_error",
            "request_check_unavailable",
        ),
    ] {
        fixture.hooks.refuse_next(refusal);
        let reply = guarded(codex(&fixture).send()).await.unwrap();
        assert_eq!(reply.status(), status, "{refusal:?}");
        assert_eq!(reply.headers().get("retry-after"), None, "{refusal:?}");
        let answer: Value = guarded(reply.json()).await.unwrap();
        assert_eq!(answer["error"]["type"], kind, "{refusal:?}");
        assert_eq!(answer["error"]["code"], code, "{refusal:?}");
    }
    fixture.hooks.panic_next();
    let reply = guarded(codex(&fixture).send()).await.unwrap();
    assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
    let answer: Value = guarded(reply.json()).await.unwrap();
    assert_eq!(answer["error"]["code"], "request_check_unavailable");
    let finished = fixture.finish().await;
    assert_eq!(finished.starts.len(), 4);
    assert_eq!(finished.ends, []);
    assert_eq!(received.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test]
async fn admitted_metered_answer_ends_with_its_status_and_its_record_carries_its_id() {
    let (upstream, mut received) = recording_upstream(StatusCode::OK, CLAUDE_JSON).await;
    let fixture = HookedGateway::load(&api_key_logins(&upstream.url())).await;
    let reply = guarded(claude(&fixture, "/v1/messages").send())
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    assert_eq!(guarded(reply.text()).await.unwrap(), CLAUDE_JSON);
    let (path, uploaded) = received.try_recv().unwrap();
    assert_eq!(
        (path.as_str(), uploaded.as_ref()),
        ("/anthropic/v1/messages", MESSAGE.as_bytes())
    );

    let finished = fixture.finish().await;
    let [started] = finished.starts.try_into().unwrap();
    assert_eq!(
        started.claims,
        json!({"kid": "fixture", "agent": "claude", "loginId": "claude-key", "turnId": "turn-1", "exp": FUTURE})
    );
    assert_eq!(started.route, Route::ClaudeMessages);
    assert_eq!(started.body, uploaded);
    let end = RequestEnd::new(started.id, Some(StatusCode::OK), true);
    assert_eq!(finished.ends, [end]);
    let [record] = finished.records.try_into().unwrap();
    assert_eq!(record.request_id, started.id);
}

#[tokio::test]
async fn admitted_upstream_error_ends_with_its_status_and_gives_no_record() {
    let error = r#"{"type":"error"}"#;
    let (upstream, _received) = recording_upstream(StatusCode::TOO_MANY_REQUESTS, error).await;
    let fixture = HookedGateway::load(&api_key_logins(&upstream.url())).await;
    let reply = guarded(claude(&fixture, "/v1/messages").send())
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::TOO_MANY_REQUESTS);
    let finished = fixture.finish().await;
    let [started] = finished.starts.try_into().unwrap();
    let end = RequestEnd::new(started.id, Some(StatusCode::TOO_MANY_REQUESTS), false);
    assert_eq!(finished.ends, [end]);
    assert_eq!(finished.records, []);
}

#[tokio::test]
async fn refusal_after_start_ends_with_the_status_of_that_refusal() {
    let (upstream, mut received) = recording_upstream(StatusCode::OK, "{}").await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(api_login(&upstream));
    let mut fixture = HookedGateway::embedded(logins.clone()).await;
    let release = fixture.hooks.hold_next_start();
    let request = client()
        .post(format!("{}/v1/model/codex/responses", fixture.url()))
        .bearer_auth(token("sk-", "codex", LOGIN, None))
        .body("{}")
        .send();
    let (reply, started) = tokio::join!(guarded(request), async {
        let started = guarded(fixture.starts.recv()).await.unwrap();
        logins.remove();
        release.send(()).unwrap();
        started
    });
    let reply = reply.unwrap();
    assert_eq!(reply.status(), StatusCode::UNAUTHORIZED);
    let answer: Value = guarded(reply.json()).await.unwrap();
    assert_eq!(answer["error"]["code"], "turn_token_invalid");
    let finished = fixture.finish().await;
    let end = RequestEnd::new(started.id, Some(StatusCode::UNAUTHORIZED), false);
    assert_eq!(finished.ends, [end]);
    assert_eq!(received.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test]
async fn git_start_gets_an_empty_body_before_the_github_login_read() {
    let (upstream, _received) = recording_upstream(StatusCode::OK, "{}").await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(api_login(&upstream));
    let mut fixture = HookedGateway::embedded(logins.clone()).await;
    let release = fixture.hooks.hold_next_start();
    let request = client()
        .post(format!("{}/v1/git/credential", fixture.url()))
        .bearer_auth(token("sk-", "codex", LOGIN, Some("git-login")))
        .body(r#"{"ignored":true}"#)
        .send();
    let (reply, started) = tokio::join!(guarded(request), async {
        let started = guarded(fixture.starts.recv()).await.unwrap();
        logins.insert_github("git-login", github_login());
        release.send(()).unwrap();
        started
    });
    let reply = reply.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    let grant: Value = guarded(reply.json()).await.unwrap();
    assert_eq!(grant, json!({"token": "git-access"}));
    assert_eq!(started.route, Route::GitCredential);
    assert_eq!(started.body, Bytes::new());
    let finished = fixture.finish().await;
    let end = RequestEnd::new(started.id, Some(StatusCode::OK), false);
    assert_eq!(finished.ends, [end]);
    assert_eq!(finished.records, []);
}

#[tokio::test]
async fn count_tokens_runs_both_hooks_and_gives_no_record() {
    let (upstream, mut received) =
        recording_upstream(StatusCode::OK, r#"{"input_tokens":12}"#).await;
    let fixture = HookedGateway::load(&api_key_logins(&upstream.url())).await;
    let reply = guarded(claude(&fixture, "/v1/messages/count_tokens").send())
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    let (_, uploaded) = received.try_recv().unwrap();
    let finished = fixture.finish().await;
    let [started] = finished.starts.try_into().unwrap();
    assert_eq!(started.route, Route::ClaudeCountTokens);
    assert_eq!(started.body, uploaded);
    assert_eq!(
        finished.ends,
        [RequestEnd::new(started.id, Some(StatusCode::OK), false)]
    );
    assert_eq!(finished.records, []);
}

#[tokio::test]
async fn revoke_route_runs_no_hook() {
    let fixture = HookedGateway::load(&api_key_logins("http://127.0.0.1:9")).await;
    let reply = guarded(
        client()
            .post(format!("{}/v1/turn/revoke", fixture.url()))
            .bearer_auth(token("sk-", "codex", "codex-key", None))
            .send(),
    )
    .await
    .unwrap();
    assert_eq!(reply.status(), StatusCode::NO_CONTENT);
    let finished = fixture.finish().await;
    assert_eq!(finished.starts, []);
    assert_eq!(finished.ends, []);
}

/// A Codex request with the API key login of the file settings.
fn codex(fixture: &HookedGateway) -> reqwest::RequestBuilder {
    client()
        .post(format!("{}/v1/model/codex/responses", fixture.url()))
        .bearer_auth(token("sk-", "codex", "codex-key", None))
        .body("{}")
}

/// A Claude request on this route with the API key login of the file
/// settings.
fn claude(fixture: &HookedGateway, route: &str) -> reqwest::RequestBuilder {
    client()
        .post(format!("{}/v1/model/claude{route}", fixture.url()))
        .bearer_auth(token("sk-ant-api-", "claude", "claude-key", None))
        .header("user-agent", "claude-cli/1")
        .header("anthropic-beta", "claude-code-20250219")
        .body(MESSAGE)
}

/// An upstream that sends the path and the body of each request, and
/// answers with this status and JSON body.
async fn recording_upstream(status: StatusCode, answer: &'static str) -> (Server, Received) {
    let (observed, received) = mpsc::unbounded_channel();
    let app = Router::new().fallback(move |request: Request| {
        let observed = observed.clone();
        async move {
            let (parts, body) = request.into_parts();
            let body = to_bytes(body, 64 * 1024).await.unwrap();
            observed.send((parts.uri.path().to_owned(), body)).unwrap();
            (status, [("content-type", "application/json")], answer)
        }
    });
    (Server::start(app).await, received)
}

fn github_login() -> GitHubLogin {
    GitHubLogin {
        tokens: Tokens {
            access_token: SensitiveString::new("git-access"),
            refresh_token: SensitiveString::new("git-refresh"),
            expires_at: Timestamp::from_millis(FUTURE).unwrap(),
        },
        client_id: "test-app".to_owned(),
        client_secret: SensitiveString::new("test-app-secret"),
        refresh_url: None,
    }
}
