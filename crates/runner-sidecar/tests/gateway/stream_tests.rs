//! Response streaming, disconnects, and header and body redaction.

use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::StatusCode;
use futures_util::{StreamExt as _, stream};
use tempfile::TempDir;
use tokio::sync::oneshot;

use super::oauth_tests::seed;
use super::support::{FUTURE, Server, api_key_logins, client, gateway, private_file, token};

#[tokio::test]
async fn forwards_a_live_answer_and_cancels_it_on_disconnect() {
    let (closed, upstream_closed) = oneshot::channel();
    let closed = std::sync::Arc::new(std::sync::Mutex::new(Some(closed)));
    let upstream = Server::start(Router::new().fallback(move || {
        let closed = Closed(closed.lock().unwrap().take());
        async move {
            let first = Ok::<_, std::io::Error>(Bytes::from_static(b"data: first\n\n"));
            let body = stream::iter([first])
                .chain(stream::pending())
                .map(move |chunk| {
                    let _keep_until_closed = &closed;
                    chunk
                });
            (
                StatusCode::OK,
                [("content-type", "text/event-stream")],
                Body::from_stream(body),
            )
        }
    }))
    .await;
    let dir = TempDir::new().unwrap();
    let sidecar = gateway(&dir, &api_key_logins(&upstream.url())).await;
    let turn = token("sk-", "codex", "codex-key", None);
    {
        let mut answer = tokio::time::timeout(
            Duration::from_secs(5),
            client()
                .post(format!("{}/v1/model/codex/responses", sidecar.url()))
                .bearer_auth(turn)
                .body("{}")
                .send(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let bytes = tokio::time::timeout(Duration::from_secs(5), answer.chunk())
            .await
            .unwrap();
        assert_eq!(bytes.unwrap(), Some(Bytes::from_static(b"data: first\n\n")));
    }
    tokio::time::timeout(Duration::from_secs(5), upstream_closed)
        .await
        .unwrap()
        .unwrap();
}

struct Closed(Option<oneshot::Sender<()>>);

impl Drop for Closed {
    fn drop(&mut self) {
        if let Some(closed) = self.0.take() {
            let _ = closed.send(());
        }
    }
}

#[tokio::test]
async fn upstream_errors_mask_credentials_across_chunks_and_headers() {
    let upstream = Server::start(Router::new().fallback(|| async {
        let chunks = [
            "{\"error\":\"test-op",
            "enai-key\",\"escaped\":\"test-\\u00",
            "6fpenai-key\",\"keep\":true}",
        ]
        .map(|text| Ok::<_, std::io::Error>(Bytes::from_static(text.as_bytes())));
        (
            StatusCode::BAD_REQUEST,
            [
                ("x-request-id", "test-\\u006fpenai-key-1"),
                ("request-id", "test-openai-key-2"),
                ("x-ratelimit-test-openai-key", "10"),
                ("x-ratelimit-limit", "100"),
                ("set-cookie", "test-openai-key"),
            ],
            Body::from_stream(futures_util::stream::iter(chunks)),
        )
    }))
    .await;
    let dir = TempDir::new().unwrap();
    let sidecar = gateway(&dir, &api_key_logins(&upstream.url())).await;
    let turn = token("sk-", "codex", "codex-key", None);
    let response = client()
        .post(format!("{}/v1/model/codex/responses", sidecar.url()))
        .bearer_auth(turn)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.headers()["x-request-id"], "[redacted]-1");
    assert_eq!(response.headers()["request-id"], "[redacted]-2");
    assert_eq!(response.headers().get("x-ratelimit-test-openai-key"), None);
    assert_eq!(response.headers()["x-ratelimit-limit"], "100");
    assert_eq!(response.headers().get("set-cookie"), None);
    assert_eq!(
        response.text().await.unwrap(),
        r#"{"error":"[redacted]","escaped":"[redacted]","keep":true}"#
    );
}

#[tokio::test]
async fn forwarded_oauth_error_masks_access_and_refresh_tokens() {
    let upstream = Server::start(Router::new().fallback(|| async {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [("x-request-id", "fixture-access/fixture-refresh")],
            r#"{"access":"fixture-access","refresh":"fixture-refresh"}"#,
        )
    }))
    .await;
    let dir = TempDir::new().unwrap();
    private_file(
        &dir.path().join("claude.json"),
        seed("fixture-access", "fixture-refresh", FUTURE).to_string(),
    );
    let address = upstream.url();
    let settings = format!(
        "\n[[logins]]\nid = 'claude-oauth'\nagent = 'claude'\nkind = 'token'\n\
         token_file = 'claude.json'\nrefresh_url = '{address}/refresh'\nupstream = '{address}'\n"
    );
    let sidecar = gateway(&dir, &settings).await;
    let response = client()
        .post(format!("{}/v1/model/claude/v1/messages", sidecar.url()))
        .bearer_auth(token("sk-ant-oat01-", "claude", "claude-oauth", None))
        .header("user-agent", "claude-cli/1")
        .header("anthropic-beta", "claude-code-20250219, oauth-2025-04-20")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["x-request-id"], "[redacted]/[redacted]");
    assert_eq!(
        response.text().await.unwrap(),
        r#"{"access":"[redacted]","refresh":"[redacted]"}"#
    );
}
