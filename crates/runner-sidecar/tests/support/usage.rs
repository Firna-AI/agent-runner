//! A channel-backed usage sink and the embedded gateway that calls it.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::get;
use axum::{Json, Router};
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use runner_sidecar::Gateway;
use runner_sidecar::logins::{ModelCredential, Tokens};
use runner_sidecar::usage::{ModelUsage, UsageSink, UsageSinkError};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use super::stores::{MemoryLogins, MemoryRevocations, api_login, embedded_with_usage, turn};
use super::{CLAUDE_KEY, FUTURE, Server, client};

/// The sink records each call before performing its configured action.
pub struct MemoryUsage {
    records: mpsc::UnboundedSender<ModelUsage>,
    next: Mutex<Option<NextCall>>,
}

enum NextCall {
    Fail,
    Hold(oneshot::Receiver<()>),
}

impl MemoryUsage {
    fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<ModelUsage>) {
        let (records, received) = mpsc::unbounded_channel();
        let sink = Self {
            records,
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

/// A gateway and its test servers and sink.
pub struct MeteredGateway {
    _upstream: Server,
    /// The loopback server for the gateway's router.
    pub sidecar: Server,
    /// The embedded gateway.
    pub gateway: Gateway,
    /// The sink that observes the report calls.
    pub sink: Arc<MemoryUsage>,
    /// The reports delivered so far.
    pub records: mpsc::UnboundedReceiver<ModelUsage>,
}

impl MeteredGateway {
    /// Start a gateway with a fixture login and upstream.
    pub async fn start(endpoint: Endpoint, upstream: Router) -> Self {
        let upstream = match endpoint {
            Endpoint::ChatGpt => upstream.route(
                "/backend-api/wham/accounts/check",
                get(|| async {
                    Json(json!({"accounts": [{
                        "id": "account-1",
                        "workspace_backend_origin": "NO_CONSTRAINT",
                        "account_routing_override": "NO_CONSTRAINT"
                    }]}))
                }),
            ),
            _ => upstream,
        };
        let upstream = guarded(Server::start(upstream)).await;
        let logins = Arc::new(MemoryLogins::default());
        let mut login = api_login(&upstream);
        match endpoint {
            Endpoint::Claude | Endpoint::ClaudeCount => {
                login.agent = Agent::Claude;
                login.credential = ModelCredential::ApiKey(SensitiveString::new(CLAUDE_KEY));
            }
            Endpoint::OpenAi => {}
            Endpoint::ChatGpt => {
                login.credential = ModelCredential::OAuth {
                    tokens: Tokens {
                        access_token: SensitiveString::new("fixture-access"),
                        refresh_token: SensitiveString::new("fixture-refresh"),
                        expires_at: Timestamp::from_millis(FUTURE).unwrap(),
                    },
                    account_id: Some("account-1".to_owned()),
                    refresh_url: None,
                    client_id: None,
                };
            }
        }
        logins.insert(login);
        let (sink, records) = MemoryUsage::new();
        let gateway = embedded_with_usage(
            logins,
            Arc::new(MemoryRevocations::default()),
            Some(sink.clone()),
        );
        let sidecar = guarded(Server::start(gateway.router())).await;
        Self {
            _upstream: upstream,
            sidecar,
            gateway,
            sink,
            records,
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

/// Bound an asynchronous wait without testing wall-clock runtime.
pub async fn guarded<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("usage test hung")
}
