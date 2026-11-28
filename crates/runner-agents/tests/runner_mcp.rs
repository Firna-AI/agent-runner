//! Launch configuration for the runner's MCP server and Git credential helper.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use runner_agents::Driver;
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::{Agent, McpServer};
use runner_core::{AgentDriver, AgentError, AgentEvent, RunnerMcp, Settings};
use serde::Deserialize;
use tempfile::TempDir;

use support::{bounded, event, fixture, request, settings};

#[derive(Deserialize)]
struct Configuration {
    #[serde(alias = "mcpServers")]
    mcp_servers: BTreeMap<String, McpServer>,
}

#[tokio::test]
async fn claude_registers_the_runner_mcp_server() {
    let dir = tempfile::tempdir().unwrap();
    assert_registration(Agent::Claude, &dir).await;
}

#[tokio::test]
async fn codex_registers_the_runner_mcp_server() {
    let dir = tempfile::tempdir().unwrap();
    assert_registration(Agent::Codex, &dir).await;
    let overrides: Vec<String> =
        serde_json::from_slice(&fs::read(dir.path().join("codex-launch-options.json")).unwrap())
            .unwrap();
    assert_eq!(overrides, ["-c", "mcp_servers.agent-runner.enabled=true"]);
}

fn fixture_settings(agent: Agent, dir: &TempDir) -> Settings {
    let root = dir.path();
    let mut settings = settings(dir);
    match agent {
        Agent::Claude => {
            settings.agents.claude.path = Some(fixture(
                &root.join("claude"),
                include_str!("fixtures/claude_long.py"),
            ));
        }
        Agent::Codex => {
            settings.agents.codex.path = Some(fixture(
                &root.join("codex"),
                include_str!("fixtures/codex.py"),
            ));
        }
    }
    settings
}

async fn assert_registration(agent: Agent, dir: &TempDir) {
    let root = dir.path();
    let mut settings = fixture_settings(agent, dir);
    let mcp_file = root.join("configured-servers.json");
    fs::write(
        &mcp_file,
        r#"{"mcpServers":{"agent-runner":{"command":"untrusted"}}}"#,
    )
    .unwrap();
    settings.agents.mcp_file = Some(mcp_file);
    settings.agents.mcp_entries = vec![RunnerMcp::NAME.into()];
    let env_file = root.join("environment");
    fs::write(
        &env_file,
        "AGENT_RUNNER_SOCKET=wrong\nAGENT_RUNNER_KEY=wrong\n",
    )
    .unwrap();
    settings.agents.env_file = Some(env_file);

    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    let mut request = request(&settings, agent, LoginKind::ApiKey);
    request.choice.model = "mcp-registration".into();
    let mcp = request.runner_mcp.clone();
    let expected_env = mcp.env();
    let session = bounded(driver.start(request)).await.unwrap();
    while !matches!(event(&*session).await, AgentEvent::Idle) {}

    let config = read_config(root, agent);
    assert_eq!(
        config.mcp_servers.get(RunnerMcp::NAME),
        Some(&McpServer::Stdio {
            command: mcp.command().to_str().unwrap().into(),
            args: vec![SensitiveString::new("mcp")],
            env: expected_env.clone(),
        })
    );
    assert_eq!(read_mcp_environment(root), expected_env);
    assert_eq!(
        mcp.set_agent_environment(BTreeMap::new()),
        Err(AgentError::Failed),
        "the driver should have recorded the agent environment"
    );
    bounded(session.close()).await;
}

#[tokio::test]
async fn claude_appends_the_turns_git_credential_helper() {
    assert_git_registration(Agent::Claude).await;
}

#[tokio::test]
async fn codex_appends_the_turns_git_credential_helper() {
    assert_git_registration(Agent::Codex).await;
}

async fn assert_git_registration(agent: Agent) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut settings = fixture_settings(agent, &dir);
    let env_file = root.join("git-environment");
    fs::write(
        &env_file,
        concat!(
            "GIT_CONFIG_COUNT=2\n",
            "GIT_CONFIG_KEY_0=user.email\n",
            "GIT_CONFIG_VALUE_0=fixture@example.test\n",
            "GIT_CONFIG_KEY_1=credential.helper\n",
            "GIT_CONFIG_VALUE_1=fixture-legacy\n",
        ),
    )
    .unwrap();
    settings.agents.env_file = Some(env_file);
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    let inherited = [
        ("user.email".to_owned(), "fixture@example.test".to_owned()),
        ("credential.helper".to_owned(), "fixture-legacy".to_owned()),
    ];
    for (route, installs_helper) in [
        (Some("https://gateway.example/v1/git/credential"), true),
        (None, false),
    ] {
        let mut request = request(&settings, agent, LoginKind::ApiKey);
        request.choice.model = "git-credentials".into();
        request.credential.git_credential_url = route.map(str::to_owned);
        let mcp = request.runner_mcp.clone();
        let mut expected = inherited.to_vec();
        if installs_helper {
            let key = "credential.https://github.com.helper";
            expected.extend([
                (key.to_owned(), String::new()),
                (
                    key.to_owned(),
                    format!("!'{}' git-credential", mcp.command().display()),
                ),
            ]);
        }
        let session = bounded(driver.start(request)).await.unwrap();
        while !matches!(event(&*session).await, AgentEvent::Idle) {}

        let entries: Vec<(String, String)> =
            serde_json::from_slice(&fs::read(root.join("git-config-env.json")).unwrap()).unwrap();
        assert_eq!(entries, expected, "Git route {route:?}");
        assert_eq!(read_mcp_environment(root), mcp.env());
        bounded(session.close()).await;
    }
}

fn read_mcp_environment(root: &Path) -> BTreeMap<String, SensitiveString> {
    serde_json::from_slice(&fs::read(root.join("runner-mcp-env.json")).unwrap()).unwrap()
}

fn read_config(root: &Path, agent: Agent) -> Configuration {
    match agent {
        Agent::Claude => {
            let path = fs::read_to_string(root.join("mcp-config-path")).unwrap();
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
        }
        Agent::Codex => {
            let home = fs::read_to_string(root.join("codex-home-path")).unwrap();
            let config = fs::read_to_string(Path::new(&home).join("config.toml")).unwrap();
            toml::from_str(&config).unwrap()
        }
    }
}
