//! A channel-backed usage sink and a gateway with file stores.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use futures_util::{StreamExt as _, stream};
use runner_protocol::credentials::LoginKind;
use runner_protocol::turns::Agent;
use runner_sidecar::Gateway;
use runner_sidecar::usage::{ModelUsage, UsageSink, UsageSinkError};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};

use crate::oauth_tests::seed;

use super::stores::{LOGIN, turn};
use super::{CLAUDE_KEY, FUTURE, OPENAI_KEY, Server, client, gateway_settings, private_file};

const ACCOUNT_ID: &str = "account-1";

/// The sink records each call before performing its configured action.
pub struct MemoryUsage {
    records: mpsc::UnboundedSender<ModelUsage>,
    metered_logins: Option<BTreeSet<String>>,
    next: Mutex<Option<NextCall>>,
}

enum NextCall {
    Fail,
    Hold(oneshot::Receiver<()>),
}

impl MemoryUsage {
    fn new(metered_logins: Option<&[&str]>) -> (Arc<Self>, mpsc::UnboundedReceiver<ModelUsage>) {
        let (records, received) = mpsc::unbounded_channel();
        let sink = Self {
            records,
            metered_logins: metered_logins
                .map(|ids| ids.iter().copied().map(str::to_owned).collect()),
            next: Mutex::new(None),
        };
        (Arc::new(sink), received)
    }

    /// Fail the next call after recording its input.
    pub fn fail_next(&self) {
        *self.next.lock().unwrap() = Some(NextCall::Fail);
    }

    /// Hold the next call until the test releases it.
    pub fn hold_next(&self) -> oneshot::Sender<()> {
        let (release, held) = oneshot::channel();
        *self.next.lock().unwrap() = Some(NextCall::Hold(held));
        release
    }
}

#[async_trait::async_trait]
impl UsageSink for MemoryUsage {
    fn meters(&self, login_id: &str) -> bool {
        self.metered_logins
            .as_ref()
            .is_none_or(|ids| ids.contains(login_id))
    }

    async fn record(&self, usage: ModelUsage) -> Result<(), UsageSinkError> {
        let next = self.next.lock().unwrap().take();
        self.records.send(usage).or(Err(UsageSinkError))?;
        match next {
            Some(NextCall::Fail) => Err(UsageSinkError),
            Some(NextCall::Hold(held)) => guarded(held).await.or(Err(UsageSinkError)),
            None => Ok(()),
        }
    }
}

/// The gateway route and login used by a usage test.
#[derive(Clone, Copy)]
pub enum Endpoint {
    /// Claude messages using an API key.
    Claude,
    /// Claude count_tokens using the same API key.
    ClaudeCount,
    /// Responses using an API key.
    OpenAi,
    /// Codex responses using an account login.
    ChatGpt,
}

impl Endpoint {
    fn login_settings(self, dir: &TempDir, upstream: &str) -> String {
        let (agent, credential) = match self {
            Self::Claude | Self::ClaudeCount => (
                "claude",
                format!("kind = 'api-key'\napi_key = '{CLAUDE_KEY}'"),
            ),
            Self::OpenAi => (
                "codex",
                format!("kind = 'api-key'\napi_key = '{OPENAI_KEY}'"),
            ),
            Self::ChatGpt => {
                let token_file = "codex.json";
                private_file(
                    &dir.path().join(token_file),
                    seed("fixture-access", "fixture-refresh", FUTURE).to_string(),
                );
                (
                    "codex",
                    format!(
                        "kind = 'token'\naccount_id = '{ACCOUNT_ID}'\ntoken_file = '{token_file}'"
                    ),
                )
            }
        };
        format!(
            "[[logins]]\nid = '{LOGIN}'\nagent = '{agent}'\nupstream = '{upstream}'\n{credential}"
        )
    }
}

/// A gateway and its test servers and sink.
pub struct MeteredGateway {
    _upstream: Server,
    /// The loopback server for the gateway's router.
    pub sidecar: Server,
    /// The gateway with file stores.
    pub gateway: Gateway,
    /// The sink that observes the report calls.
    pub sink: Arc<MemoryUsage>,
    /// The reports delivered so far.
    pub records: mpsc::UnboundedReceiver<ModelUsage>,
    _dir: TempDir,
}

impl MeteredGateway {
    /// Start a gateway with a fixture login and upstream.
    pub async fn start(endpoint: Endpoint, upstream: Router) -> Self {
        Self::start_with_metered_logins(endpoint, upstream, None).await
    }

    /// Start with a sink that can restrict metering to the given login IDs.
    pub async fn start_with_metered_logins(
        endpoint: Endpoint,
        upstream: Router,
        metered_logins: Option<&[&str]>,
    ) -> Self {
        let upstream = match endpoint {
            Endpoint::ChatGpt => upstream.route(
                "/backend-api/wham/accounts/check",
                get(|| async {
                    Json(json!({"accounts": [{
                        "id": ACCOUNT_ID,
                        "workspace_backend_origin": "NO_CONSTRAINT",
                        "account_routing_override": "NO_CONSTRAINT"
                    }]}))
                }),
            ),
            _ => upstream,
        };
        let upstream = guarded(Server::start(upstream)).await;
        let dir = TempDir::new().unwrap();
        let path = gateway_settings(&dir, &endpoint.login_settings(&dir, &upstream.url()));
        let (sink, records) = MemoryUsage::new(metered_logins);
        let gateway = guarded(Gateway::load_with_usage(&path, sink.clone()))
            .await
            .unwrap();
        let sidecar = guarded(Server::start(gateway.router())).await;
        Self {
            _upstream: upstream,
            sidecar,
            gateway,
            sink,
            records,
            _dir: dir,
        }
    }

    /// Prepare a request using the signed claims for this login.
    pub fn request(&self, endpoint: Endpoint) -> reqwest::RequestBuilder {
        let (path, agent, kind) = match endpoint {
            Endpoint::Claude => ("/claude/v1/messages", Agent::Claude, LoginKind::ApiKey),
            Endpoint::ClaudeCount => (
                "/claude/v1/messages/count_tokens",
                Agent::Claude,
                LoginKind::ApiKey,
            ),
            Endpoint::OpenAi => ("/codex/responses", Agent::Codex, LoginKind::ApiKey),
            Endpoint::ChatGpt => (
                "/codex/backend-api/codex/responses",
                Agent::Codex,
                LoginKind::Token,
            ),
        };
        let turn = turn(agent, kind, "metered-turn");
        let request = client()
            .post(format!("{}/v1/model{path}", self.sidecar.url()))
            .bearer_auth(turn.expose())
            .body("{}");
        if agent == Agent::Claude {
            request
                .header("user-agent", "claude-cli/1")
                .header("anthropic-beta", "claude-code-20250219")
        } else {
            request
        }
    }

    /// Check the forwarded prefix, then disconnect from the rest of the answer.
    pub async fn disconnect_after_prefix(&self, endpoint: Endpoint, prefix: &str) {
        let mut reply = guarded(self.request(endpoint).send()).await.unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        let mut seen = Vec::new();
        while seen.len() < prefix.len() {
            let bytes = guarded(reply.chunk()).await.unwrap().unwrap();
            seen.extend_from_slice(&bytes);
        }
        assert_eq!(seen, prefix.as_bytes());
    }

    /// Stop serving and retrieve every report sent before shutdown finished.
    pub async fn finish(mut self) -> Vec<ModelUsage> {
        guarded(self.sidecar.stop()).await;
        guarded(self.gateway.finish()).await;
        let mut records = Vec::new();
        while let Ok(record) = self.records.try_recv() {
            records.push(record);
        }
        records
    }
}

/// Serve a fixed answer for each request.
pub fn upstream(media: &'static str, bytes: &'static str) -> Router {
    Router::new().fallback(move || async move { ([("content-type", media)], bytes) })
}

/// Serve a prefix, then wait for a tail or release the receiver when the body drops.
pub fn paused_after_start(start: &'static str) -> (Router, oneshot::Sender<&'static [u8]>) {
    let (send_tail, tail) = oneshot::channel();
    let tail = Arc::new(Mutex::new(Some(tail)));
    let app = Router::new().fallback(move || {
        let tail = tail.lock().unwrap().take().unwrap();
        async move {
            let first = Ok(Bytes::from_static(start.as_bytes()));
            let rest = stream::once(async move { tail.await.map(Bytes::from_static) });
            let events = stream::iter([first]).chain(rest);
            (
                [("content-type", "text/event-stream")],
                Body::from_stream(events),
            )
        }
    });
    (app, send_tail)
}

/// Check the status and every byte of a complete answer.
pub async fn assert_forwarded(fixture: &MeteredGateway, endpoint: Endpoint, bytes: &str) {
    let reply = guarded(fixture.request(endpoint).send()).await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    assert_eq!(guarded(reply.bytes()).await.unwrap(), bytes.as_bytes());
}

/// Bound an asynchronous wait without testing wall-clock runtime.
pub async fn guarded<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("usage test hung")
}
