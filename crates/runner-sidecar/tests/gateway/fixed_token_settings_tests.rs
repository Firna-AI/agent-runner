//! A fixed Claude subscription token in the binary's private settings.

use axum::Router;
use axum::http::{HeaderMap, StatusCode, header};
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;
use runner_sidecar::Gateway;
use runner_sidecar::error::Error;
use tempfile::TempDir;
use tokio::sync::mpsc;

use super::store_login_tests::claude_request;
use super::support::stores::{FIXED_TOKEN, LOGIN, turn};
use super::support::{Server, client, gateway_settings, load_gateway};

#[tokio::test]
async fn fixed_token_settings_load_and_forward_the_claude_subscription() {
    let (observed, mut requests) = mpsc::unbounded_channel::<HeaderMap>();
    let upstream = Server::start(Router::new().fallback(move |headers: HeaderMap| {
        let observed = observed.clone();
        async move {
            observed.send(headers).unwrap();
            "subscription response"
        }
    }))
    .await;
    let dir = TempDir::new().unwrap();
    let gateway = load_gateway(
        &dir,
        &format!(
            "
[[logins]]
id = '{LOGIN}'
agent = 'claude'
kind = 'token'
fixed_token = '{FIXED_TOKEN}'
upstream = '{}'
",
            upstream.url()
        ),
    )
    .await;
    let sidecar = Server::start(gateway.router()).await;
    let turn = turn(Agent::Claude, LoginKind::Token, "file-fixed-token");
    let beta = "claude-code-20250219, oauth-2025-04-20, keep-this";
    let answer = claude_request(&client(), &sidecar, &turn)
        .header("anthropic-beta", beta)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(answer.text().await.unwrap(), "subscription response");

    let headers = requests.try_recv().unwrap();
    assert_eq!(
        headers[header::AUTHORIZATION],
        format!("Bearer {FIXED_TOKEN}")
    );
    assert_eq!(headers.get("x-api-key"), None);
    assert_eq!(
        headers.get_all("anthropic-beta").iter().collect::<Vec<_>>(),
        ["claude-code-20250219", beta]
    );
    sidecar.stop().await;
    gateway.finish().await;
}

#[tokio::test]
async fn fixed_token_settings_reject_an_invalid_agent_kind_field_or_value() {
    let cases = [
        ("Codex agent", "codex", "token", "'valid'", ""),
        ("API key kind", "claude", "api-key", "'valid'", ""),
        (
            "API key field",
            "claude",
            "token",
            "'valid'",
            "api_key = 'key'",
        ),
        (
            "token file",
            "claude",
            "token",
            "'valid'",
            "token_file = 'missing.json'",
        ),
        (
            "account ID",
            "claude",
            "token",
            "'valid'",
            "account_id = 'account'",
        ),
        (
            "refresh URL",
            "claude",
            "token",
            "'valid'",
            "refresh_url = 'https://example.invalid/token'",
        ),
        (
            "client ID",
            "claude",
            "token",
            "'valid'",
            "client_id = 'client'",
        ),
        ("empty value", "claude", "token", "''", ""),
        ("space in value", "claude", "token", "'two words'", ""),
        ("control byte", "claude", "token", r#""line\nbreak""#, ""),
        ("non-ASCII value", "claude", "token", "'é'", ""),
    ];
    for (case, agent, kind, token, field) in cases {
        let dir = TempDir::new().unwrap();
        let path = gateway_settings(
            &dir,
            &format!(
                "
[[logins]]
id = 'test-login'
agent = '{agent}'
kind = '{kind}'
fixed_token = {token}
{field}
"
            ),
        );
        assert!(
            matches!(Gateway::load(&path).await, Err(Error::Settings)),
            "{case}: expected a settings error"
        );
    }
}
