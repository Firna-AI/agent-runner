//! Reports for a second upstream 401 in the same OAuth request.

use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::IntoResponse as _;
use axum::{Json, Router};
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;
use runner_sidecar::logins::{LoginId, LoginRefusal, ModelCredential};
use serde_json::json;

use super::assert_error;
use super::oauth_tests::rotation;
use super::support::stores::{LOGIN, MemoryLogins, MemoryRevocations, embedded, oauth_login, turn};
use super::support::{FUTURE, Server, client};

const ACCOUNTS: &str = "/backend-api/wham/accounts/check";
const RESPONSES: &str = "/backend-api/codex/responses";

#[tokio::test]
async fn chatgpt_replay_and_responses_401s_report_once_after_refresh() {
    let client = client();
    for (case, method, path) in [
        ("accounts replay", Method::GET, ACCOUNTS),
        ("responses after accounts refresh", Method::POST, RESPONSES),
    ] {
        let accounts_succeeds_after_refresh = path == RESPONSES;
        let calls = Arc::new(Mutex::new(Vec::new()));
        let upstream = Server::start(Router::new().fallback({
            let calls = calls.clone();
            move |request: Request| {
                let calls = calls.clone();
                async move {
                    let path = request.uri().path();
                    let auth = request.headers().get(header::AUTHORIZATION);
                    calls.lock().unwrap().push((path.to_owned(), auth.cloned()));
                    match path {
                        "/refresh" => {
                            Json(rotation("fresh-access", "fresh-refresh")).into_response()
                        }
                        ACCOUNTS
                            if accounts_succeeds_after_refresh
                                && auth.is_some_and(|value| value == "Bearer fresh-access") =>
                        {
                            Json(json!({"accounts": [{
                                "id": "account-1",
                                "workspace_backend_origin": "NO_CONSTRAINT",
                                "account_routing_override": "NO_CONSTRAINT"
                            }]}))
                            .into_response()
                        }
                        ACCOUNTS | RESPONSES => StatusCode::UNAUTHORIZED.into_response(),
                        _ => StatusCode::NOT_FOUND.into_response(),
                    }
                }
            }
        }))
        .await;
        let logins = Arc::new(MemoryLogins::default());
        let mut login = oauth_login(&upstream, FUTURE);
        login.agent = Agent::Codex;
        let ModelCredential::OAuth { account_id, .. } = &mut login.credential else {
            panic!("expected an OAuth login");
        };
        *account_id = Some("account-1".to_owned());
        logins.insert(login);
        let gateway = embedded(logins.clone(), Arc::new(MemoryRevocations::default()));
        let sidecar = Server::start(gateway.router()).await;
        let turn = turn(Agent::Codex, LoginKind::Token, "chatgpt-second-401");
        let answer = client
            .request(method, format!("{}/v1/model/codex{path}", sidecar.url()))
            .bearer_auth(turn.expose())
            .body(if path == RESPONSES { "{}" } else { "" })
            .send()
            .await
            .unwrap();
        assert_error(
            answer,
            StatusCode::BAD_GATEWAY,
            "model_upstream_unavailable",
            case,
        )
        .await;
        sidecar.stop().await;
        gateway.finish().await;

        let old = Some(HeaderValue::from_static("Bearer old-access"));
        let fresh = Some(HeaderValue::from_static("Bearer fresh-access"));
        let mut expected = vec![
            (ACCOUNTS.to_owned(), old),
            ("/refresh".to_owned(), None),
            (ACCOUNTS.to_owned(), fresh.clone()),
        ];
        if accounts_succeeds_after_refresh {
            expected.push((RESPONSES.to_owned(), fresh));
        }
        assert_eq!(*calls.lock().unwrap(), expected, "{case}: provider calls");
        logins.assert_refusals(
            &[(
                LoginId::Model(LOGIN.to_owned()),
                LoginRefusal::UnauthorizedAfterRefresh,
            )],
            case,
        );
    }
}
