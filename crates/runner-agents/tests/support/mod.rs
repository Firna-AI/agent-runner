//! Temporary workspace and fixture process shared by process integration tests.

use std::fs;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use runner_core::protocol::credentials::{GatewayCredential, LoginKind, TurnCredential};
use runner_core::protocol::ids::{MessageId, RootId, RunnerId, ThreadId, TurnId};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turn_events::TurnContext;
use runner_core::protocol::turns::{Agent, AgentChoice, Effort, UserMessage};
use runner_core::{
    AgentEvent, AgentInput, AgentSession, AgentStart, RootSettings, RunnerMcp, RunnerSettings,
    Settings,
};
use tempfile::TempDir;

pub(crate) fn fixture(path: &Path, body: &str) -> PathBuf {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    path.to_owned()
}

pub(crate) fn settings(dir: &TempDir) -> Settings {
    Settings {
        runner: RunnerSettings {
            id: RunnerId::new("fixture").unwrap(),
            state_file: dir.path().join("state.json"),
        },
        connection: Default::default(),
        roots: vec![RootSettings {
            id: RootId::new("repo").unwrap(),
            path: dir.path().to_owned(),
            base_branch: None,
        }],
        agents: Default::default(),
        files: Default::default(),
        boat: Default::default(),
        stats: Default::default(),
        ports: Default::default(),
        skills: Default::default(),
        org_skills: Default::default(),
        update: Default::default(),
    }
}

pub(crate) fn request(settings: &Settings, agent: Agent, login_kind: LoginKind) -> AgentStart {
    AgentStart {
        turn: TurnContext {
            thread_id: ThreadId::new("fixture-thread").unwrap(),
            turn_id: TurnId::new("fixture-turn").unwrap(),
        },
        choice: AgentChoice {
            agent,
            model: "model-test".into(),
            effort: Effort::Ultra,
            fast: true,
        },
        initial: AgentInput {
            message: Some(UserMessage {
                id: MessageId::new("first-message").unwrap(),
                text: "Read this.".into(),
            }),
            ..Default::default()
        },
        conversation: None,
        instructions: Some("Keep the project instructions.".into()),
        commit_author: None,
        mcp_servers: Default::default(),
        tools: Arc::from([]),
        runner_mcp: RunnerMcp::new(
            settings.roots[0].path.join("runner executable"),
            settings.roots[0].path.join("runner.sock"),
        ),
        credential: TurnCredential::Gateway(GatewayCredential {
            gateway_url: "http://127.0.0.1:9/gateway".into(),
            token: SensitiveString::new("fixture-turn-token"),
            login_kind,
            account: None,
            prompt_cache_ttl: None,
            git_credential_url: None,
        }),
        settings: Arc::new(settings.agents.clone()),
        skill_directory: None,
    }
}

pub(crate) async fn bounded<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("fixture protocol did not progress")
}

pub(crate) async fn event(session: &dyn AgentSession) -> AgentEvent {
    bounded(session.next())
        .await
        .unwrap()
        .expect("fixture process closed")
}
