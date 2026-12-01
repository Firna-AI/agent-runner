//! A signed turn loses gateway access when revoked and across a sidecar restart.

use axum::Router;
use axum::http::StatusCode;
use runner_protocol::sensitive::SensitiveString;
use runner_sidecar::revocation::Client;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::support::{
    FUTURE, Server, api_key_logins, client, gateway, private_file, signed, token,
};

#[tokio::test]
async fn revoked_turn_loses_model_and_git_access_across_restart() {
    let upstream = Server::start(Router::new().fallback(|| async { StatusCode::OK })).await;
    let directory = TempDir::new().unwrap();
    let settings = api_key_logins(&upstream.url());
    let sidecar = gateway(&directory, &settings).await;
    let turn = token("sk-", "codex", "codex-key", None);
    let other = signed("sk-", "codex", "codex-key", "fixture", FUTURE - 1, None);
    let client = client();

    let invoke = |base: String, path, bearer: &str| {
        client
            .post(format!("{base}{path}"))
            .bearer_auth(bearer)
            .body(if path == "/v1/model/codex/responses" {
                "{}"
            } else {
                ""
            })
            .send()
    };
    let model = "/v1/model/codex/responses";
    let git = "/v1/git/credential";
    let revoke = "/v1/turn/revoke";
    assert_eq!(
        invoke(sidecar.localhost_url(), model, &turn)
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        invoke(sidecar.url(), revoke, "unsigned")
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let revocation = Client::new().unwrap();
    let token = SensitiveString::new(&turn);
    for base in [sidecar.localhost_url(), sidecar.url()] {
        let result = revocation
            .revoke(&format!("{base}/v1/model/codex"), &token)
            .await;
        assert!(result.is_ok(), "revocation at {base} returned {result:?}");
    }
    assert_eq!(
        invoke(sidecar.url(), git, &turn).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    sidecar.stop().await;

    let sidecar = gateway(&directory, &settings).await;
    let rejected = invoke(sidecar.url(), model, &turn).await.unwrap();
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
    let answer: serde_json::Value = rejected.json().await.unwrap();
    assert_eq!(answer["error"]["code"], "turn_token_invalid");
    assert_eq!(
        invoke(sidecar.url(), model, &other).await.unwrap().status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn configured_margin_controls_persisted_pruning() {
    let retention = format!("revocation_retention_seconds = {}", FUTURE / 1000);
    for (retention, expiry, cutoff) in [("", None, 1), (retention.as_str(), Some(1), 0)] {
        let directory = TempDir::new().unwrap();
        let state = directory.path().join("revocations.json");
        private_file(
            &state,
            json!({"entries": {"old-digest": 1}, "expired_through": 0}).to_string(),
        );
        let logins = api_key_logins("http://127.0.0.1:9");
        let settings = format!("revocations_file = 'revocations.json'\n{retention}\n{logins}");
        let sidecar = gateway(&directory, &settings).await;
        let token = SensitiveString::new(token("sk-", "codex", "codex-key", None));
        Client::new()
            .unwrap()
            .revoke(&format!("{}/v1/model/codex", sidecar.url()), &token)
            .await
            .unwrap();

        let saved: Value = serde_json::from_slice(&std::fs::read(state).unwrap()).unwrap();
        assert_eq!(
            saved["entries"]["old-digest"],
            json!(expiry),
            "{retention:?}"
        );
        assert_eq!(saved["expired_through"], cutoff, "{retention:?}");
        sidecar.stop().await;
    }
}
