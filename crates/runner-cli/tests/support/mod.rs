//! A fixture that records helper commands and a backend that runs one turn.

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use runner_agents::CLAUDE_VERSION;
use runner_core::Settings;
use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::handshake::{AgentOffer, Hello, ProtocolVersion, Welcome};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::Agent;
use runner_core::protocol::wire::Count;
use runner_transport::Transport;
use serde::Deserialize;
use serde_json::json;
use tempfile::TempDir;
use tokio::net::UnixListener;
use tokio::time::timeout;

pub(crate) struct ClaudeFixture(TempDir);

#[derive(Deserialize)]
struct Launch {
    mcp_command: String,
    mcp_args: Vec<String>,
    git: Vec<(String, String)>,
}

impl ClaudeFixture {
    pub(crate) fn new() -> Self {
        Self::configure(false)
    }

    pub(crate) fn with_git_credential_fill() -> Self {
        Self::configure(true)
    }

    fn configure(fill_git_credential: bool) -> Self {
        let fixture = Self(tempfile::tempdir().unwrap());
        let root = fixture.0.path();
        let program =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embedding_claude.py");
        let environment = root.join("agent.env");
        fs::write(
            &environment,
            format!(
                "LC_ALL=C\nTZ=UTC\nGIT_CONFIG_COUNT=0\nGIT_CONFIG_PARAMETERS=\n\
                 FIXTURE_GIT_CREDENTIAL_FILL={fill_git_credential}\n"
            ),
        )
        .unwrap();
        fs::write(
            fixture.config_path(),
            format!(
                "[runner]\nid = 'embedding-test'\nstate_file = {state}\n\
                 [connection]\ntransport = 'stdio'\n\
                 [agents]\nenv_file = {environment}\n\
                 [agents.claude]\npath = {program}\n\
                 [update]\nenabled = false\n\
                 [[roots]]\nid = 'repo'\npath = {root}\n",
                state = toml::Value::String(root.join("state.json").display().to_string()),
                environment = toml::Value::String(environment.display().to_string()),
                program = toml::Value::String(program.display().to_string()),
                root = toml::Value::String(root.display().to_string()),
            ),
        )
        .unwrap();
        fixture
    }

    pub(crate) fn config_path(&self) -> PathBuf {
        self.0.path().join("runner.toml")
    }

    pub(crate) fn settings(&self) -> Settings {
        toml::from_str(&fs::read_to_string(self.config_path()).unwrap()).unwrap()
    }

    pub(crate) fn git_credential_output(&self) -> String {
        fs::read_to_string(self.0.path().join("git-credential.txt")).unwrap()
    }

    pub(crate) fn listen_for_held_turn(&self) -> UnixListener {
        UnixListener::bind(self.0.path().join("held-turn.sock")).unwrap()
    }

    pub(crate) fn assert_helpers(&self, command: &str, mcp_args: &[&str], git_helper: &str) {
        let launch: Launch =
            serde_json::from_slice(&fs::read(self.0.path().join("helper-commands.json")).unwrap())
                .unwrap();
        assert_eq!(launch.mcp_command, command);
        assert_eq!(launch.mcp_args.as_slice(), mcp_args);
        assert_eq!(
            launch.git,
            [
                ("credential.https://github.com.helper".into(), String::new()),
                (
                    "credential.https://github.com.helper".into(),
                    git_helper.into()
                ),
            ]
        );
    }
}

pub(crate) async fn bounded<T>(future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(10), future)
        .await
        .expect("runner stdio exchange stalled")
}

pub(crate) async fn read_hello(transport: &dyn Transport) -> Hello {
    let Message::Hello(hello) = read(transport).await else {
        panic!("expected hello");
    };
    hello
}

pub(crate) async fn welcome_and_wait_ready(
    transport: &dyn Transport,
    hello: &Hello,
    accepted_protocol_versions: Vec<ProtocolVersion>,
) {
    transport
        .send(&Message::Welcome(Welcome {
            protocol_version: hello.protocol_version,
            accepted_protocol_versions,
            stream_id: hello.stream_id.clone(),
            confirmed_through: Count::ZERO,
            capabilities: Vec::new(),
            extensions: Vec::new(),
            tools: Vec::new(),
            command_budget: None,
            notice_budget: None,
            stop_cancel: None,
        }))
        .await
        .unwrap();
    while event(transport).await != BuiltinEvent::RunnerReady {}
}

pub(crate) async fn start_turn(transport: &dyn Transport, git_credential_url: &str) {
    let hello = read_hello(transport).await;
    assert_eq!(
        hello.agents,
        [AgentOffer {
            agent: Agent::Claude,
            version: CLAUDE_VERSION.into(),
            login_kinds: vec![LoginKind::Token, LoginKind::ApiKey],
            machine_login: None,
        }]
    );
    welcome_and_wait_ready(transport, &hello, vec![hello.protocol_version]).await;
    let turn = json!({
        "type": "turn", "commandId": "start", "threadId": "thread", "turnId": "helper-test",
        "choice": {"agent": "claude", "model": "fixture", "effort": "low", "fast": false},
        "message": {"id": "message", "text": "Test input"},
        "credential": {
            "gatewayUrl": "http://127.0.0.1:9/v1/model/claude",
            "gitCredentialUrl": git_credential_url,
            "token": "fixture-turn-token", "loginKind": "api-key"
        }
    });
    let turn = codec::decode(&serde_json::to_vec(&turn).unwrap()).unwrap();
    transport.send(&turn).await.unwrap();
}

pub(crate) async fn run_turn(transport: &dyn Transport, git_credential_url: &str) {
    start_turn(transport, git_credential_url).await;
    let end = loop {
        match event(transport).await {
            BuiltinEvent::TurnCompleted(end) => break end,
            BuiltinEvent::TurnFailed(end) => panic!("turn failed: {:?}", end.error),
            _ => {}
        }
    };
    assert_eq!(end.turn.turn_id.as_str(), "helper-test");
    assert_eq!(end.state, TurnEndState::Finished);
}

pub(crate) async fn drain(transport: &dyn Transport) {
    while transport.receive().await.unwrap().is_some() {}
}

async fn event(transport: &dyn Transport) -> BuiltinEvent {
    let Message::Event(envelope) = read(transport).await else {
        panic!("expected a numbered event");
    };
    let Event::Builtin(event) = envelope.event else {
        panic!("expected a built-in event");
    };
    event
}

async fn read(transport: &dyn Transport) -> Message {
    transport
        .receive()
        .await
        .unwrap()
        .expect("expected a message")
        .decode()
        .unwrap()
}
