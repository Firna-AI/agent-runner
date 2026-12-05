//! Refused and unavailable grant exchanges through loopback HTTP.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_sidecar::logins::{LoginId, LoginRefusal};
use serde_json::Value;
use tokio::sync::mpsc;

use super::assert_error;
use super::store_login_tests::claude_request;
use super::support::stores::{
    LOGIN, MemoryLogins, MemoryRevocations, api_login, embedded, github_login, oauth_login, turn,
};
use super::support::{FUTURE, Server, client, token};

pub(super) const BAD_GRANT: &str = r#"{"error":"invalid_grant"}"#;

#[tokio::test]
async fn model_refresh_reports_only_bad_grants_from_the_token_endpoint() {
    let cases = [
        ("401 with any body", 401, "<html>Unauthorized</html>", true),
        ("invalid_grant", 400, BAD_GRANT, true),
        (
            "bad_refresh_token on HTTP 200",
            200,
            r#"{"error":"bad_refresh_token"}"#,
            true,
        ),
        (
            "nested refresh_token_expired",
            400,
            r#"{"error":{"code":"refresh_token_expired"}}"#,
            true,
        ),
        (
            "mixed-case refresh_token_reused",
            403,
            r#"{"error":{"code":"REFRESH_TOKEN_Reused"}}"#,
            true,
        ),
        (
            "refresh_token_invalidated",
            400,
            r#"{"error":"refresh_token_invalidated"}"#,
            true,
        ),
        (
            "invalid_request",
            400,
            r#"{"error":"invalid_request"}"#,
            false,
        ),
        ("HTML 403", 403, "<html>Request refused</html>", false),
        ("404 with no error", 404, "{}", false),
        ("429 with a bad-grant code", 429, BAD_GRANT, false),
        ("503 with a bad-grant code", 503, BAD_GRANT, false),
        ("array at top level", 400, r#"["invalid_grant"]"#, false),
        (
            "error field as array",
            400,
            r#"{"error":["invalid_grant"]}"#,
            false,
        ),
        (
            "nested message without code",
            400,
            r#"{"error":{"message":"invalid_grant"}}"#,
            false,
        ),
        (
            "invalid JSON",
            400,
            r#"{"error":"invalid_grant"}{"other":1}"#,
            false,
        ),
        (
            "200 without usable tokens",
            200,
            r#"{"access_token":"invalid token"}"#,
            false,
        ),
    ];
    for (case, status, body, refused) in cases {
        let answer = (StatusCode::from_u16(status).unwrap(), body).into_response();
        assert_model_refresh_failure(case, answer, false, refused).await;
    }
}

#[tokio::test]
async fn a_successful_refresh_answer_preserves_tokens_alongside_a_bad_grant_code() {
    let cases = [
        (
            "usable grant",
            r#"{"access_token":"fresh-access","refresh_token":"fresh-refresh","expires_in":3600,"error":"invalid_grant"}"#,
            StatusCode::OK,
            "Bearer fresh-access",
            "fresh-access",
            "fresh-refresh",
        ),
        (
            "rotation only",
            r#"{"refresh_token":"rotated-refresh","error":"invalid_grant"}"#,
            StatusCode::FORBIDDEN,
            "login_unavailable",
            "old-access",
            "rotated-refresh",
        ),
    ];
    for (case, body, status, expected_body, access, refresh) in cases {
        let (upstream, _calls) = provider(body.into_response(), StatusCode::OK).await;
        let logins = Arc::new(MemoryLogins::default());
        logins.insert(oauth_login(&upstream, 0));
        let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
        let sidecar = Server::start(gateway.router()).await;
        let turn = turn(Agent::Claude, LoginKind::Token, "tokens-with-error-code");
        let answer = claude_request(&client(), &sidecar, &turn)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), status, "{case}: model response status");
        let reply = if status == StatusCode::OK {
            answer.text().await.unwrap()
        } else {
            let reply: Value = answer.json().await.unwrap();
            reply["error"]["code"].as_str().unwrap().to_owned()
        };
        assert_eq!(reply, expected_body, "{case}: model response body");
        sidecar.stop().await;
        gateway.finish().await;

        let saved = logins.saved_tokens();
        assert_eq!(
            saved.access_token,
            SensitiveString::new(access),
            "{case}: saved access token"
        );
        assert_eq!(
            saved.refresh_token,
            SensitiveString::new(refresh),
            "{case}: saved refresh token"
        );
        assert_eq!(
            saved.expires_at.as_millis() == 0,
            status == StatusCode::FORBIDDEN,
            "{case}: zero expiry"
        );
        logins.assert_refusals(&[], case);
    }
}

#[tokio::test]
async fn a_model_401_with_a_bad_refresh_grant_reports_only_the_grant_refusal() {
    assert_model_refresh_failure(
        "refresh refused after a model 401",
        (StatusCode::BAD_REQUEST, BAD_GRANT).into_response(),
        true,
        true,
    )
    .await;
}

#[tokio::test]
async fn a_bad_github_grant_reports_the_github_login_id() {
    let (upstream, mut calls) = provider(
        r#"{"error":"bad_refresh_token"}"#.into_response(),
        StatusCode::OK,
    )
    .await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(api_login(&upstream));
    logins.insert_github(LOGIN, github_login(&upstream));
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = token("sk-", "codex", LOGIN, Some(LOGIN));
    let answer = client()
        .post(format!("{}/v1/git/credential", sidecar.url()))
        .bearer_auth(turn)
        .send()
        .await
        .unwrap();
    assert_error(
        answer,
        StatusCode::FORBIDDEN,
        "login_unavailable",
        "bad GitHub grant",
    )
    .await;
    sidecar.stop().await;
    gateway.finish().await;

    assert_eq!(calls.try_recv().unwrap(), "/git-refresh");
    assert_eq!(calls.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    logins.assert_refusals(
        &[(
            LoginId::GitHub(LOGIN.to_owned()),
            LoginRefusal::RefreshRefused,
        )],
        "bad GitHub grant",
    );
}

pub(super) async fn assert_model_refresh_failure(
    case: &str,
    refresh: Response,
    after_401: bool,
    refused: bool,
) {
    let model_status = if after_401 {
        StatusCode::UNAUTHORIZED
    } else {
        StatusCode::OK
    };
    let (upstream, mut calls) = provider(refresh, model_status).await;
    let logins = Arc::new(MemoryLogins::default());
    logins.insert(oauth_login(&upstream, if after_401 { FUTURE } else { 0 }));
    let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "bad-model-grant");
    let answer = claude_request(&client(), &sidecar, &turn)
        .send()
        .await
        .unwrap();
    assert_error(answer, StatusCode::FORBIDDEN, "login_unavailable", case).await;
    sidecar.stop().await;
    gateway.finish().await;

    let expected_calls = if after_401 {
        &["/v1/messages", "/refresh"][..]
    } else {
        &["/refresh"][..]
    };
    for path in expected_calls {
        assert_eq!(
            calls.try_recv().as_deref(),
            Ok(*path),
            "{case}: provider call"
        );
    }
    assert_eq!(
        calls.try_recv(),
        Err(mpsc::error::TryRecvError::Empty),
        "{case}: extra call"
    );
    let report = [(
        LoginId::Model(LOGIN.to_owned()),
        LoginRefusal::RefreshRefused,
    )];
    logins.assert_refusals(if refused { &report } else { &[] }, case);
}

pub(super) async fn provider(
    refresh: Response,
    model_status: StatusCode,
) -> (Server, mpsc::UnboundedReceiver<String>) {
    let refresh = Arc::new(Mutex::new(Some(refresh)));
    let (observe, calls) = mpsc::unbounded_channel();
    let upstream = Server::start(Router::new().fallback(move |request: Request| {
        let refresh = refresh.clone();
        let observe = observe.clone();
        async move {
            let path = request.uri().path();
            observe.send(path.to_owned()).unwrap();
            match path {
                "/refresh" | "/git-refresh" => refresh.lock().unwrap().take().unwrap(),
                "/v1/messages" => (
                    model_status,
                    request.headers()[header::AUTHORIZATION]
                        .to_str()
                        .unwrap()
                        .to_owned(),
                )
                    .into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }))
    .await;
    (upstream, calls)
}
