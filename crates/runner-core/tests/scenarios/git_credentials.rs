//! Live turn credentials through the authenticated private runner socket.

use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::{AgentEvent, MemoryDisk, Services, StdioMcp};
use runner_receiver::MemoryStore;
use tokio::sync::Notify;

use crate::support::{Host, ScriptedDriver, TOKEN, bounded, event, gateway_mut, ready, send, turn};

const ENDPOINT: &str = "https://gateway.example/v1/git/credential";

#[derive(Default)]
struct Relay {
    requests: AtomicUsize,
    waiting: Notify,
}

#[runner_core::async_trait]
impl runner_core::git_credentials::Gateway for Relay {
    async fn request(
        &self,
        endpoint: &str,
        turn_token: &SensitiveString,
    ) -> Option<SensitiveString> {
        assert_eq!(endpoint, ENDPOINT);
        assert_eq!(turn_token.expose(), TOKEN);
        if self.requests.fetch_add(1, Ordering::Relaxed) == 0 {
            return Some(SensitiveString::new("fixture-github-token"));
        }
        self.waiting.notify_one();
        pending().await
    }
}

#[tokio::test]
async fn only_a_live_process_key_can_request_the_signed_turns_github_credential() {
    let (driver, mut starts) = ScriptedDriver::new();
    let gateway = Arc::new(Relay::default());
    let services = Services {
        driver,
        git_credentials: Some(gateway.clone()),
        ..Services::default()
    };
    let filter = services.filter.clone();
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let mut request = turn("thread", "git");
    gateway_mut(&mut request).git_credential_url = Some(ENDPOINT.to_owned());
    send(&backend, BuiltinCommand::Turn(Box::new(request))).await;
    let start = bounded(starts.recv()).await.unwrap();
    assert_eq!(
        start.request.git_credential_config().unwrap().entries(),
        [
            ("credential.https://github.com.helper", "".into()),
            (
                "credential.https://github.com.helper",
                "!'agent-runner' 'git-credential'".into(),
            ),
        ]
    );
    let config = start.request.runner_mcp.clone();
    let agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    let socket = config.socket_path().to_owned();
    let wrong_key = SensitiveString::new("00000000-0000-4000-8000-000000000000");
    assert_eq!(
        bounded(StdioMcp::new(socket.clone(), wrong_key).git_credential()).await,
        None
    );
    let relay = StdioMcp::new(socket, config.env()["AGENT_RUNNER_KEY"].clone());
    assert_eq!(
        bounded(relay.git_credential()).await,
        Some(SensitiveString::new("fixture-github-token"))
    );
    assert_eq!(filter.text("fixture-github-token").unwrap(), "[redacted]");

    let (pending_credential, completion) = bounded(async {
        tokio::join!(relay.git_credential(), async {
            gateway.waiting.notified().await;
            agent.event(AgentEvent::Idle);
            event(&mut backend).await
        })
    })
    .await;
    assert_eq!(pending_credential, None);
    assert!(matches!(completion, BuiltinEvent::TurnCompleted(_)));
    assert_eq!(bounded(relay.git_credential()).await, None);
    assert_eq!(gateway.requests.load(Ordering::Relaxed), 2);
    host.shutdown().await;
}
