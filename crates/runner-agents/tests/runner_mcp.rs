//! Launch configuration for the runner's process-local MCP server.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use runner_agents::Driver;
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::{Agent, McpServer};
use runner_core::{AgentDriver, AgentError, AgentEvent, RunnerMcp};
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

async fn assert_registration(agent: Agent, dir: &TempDir) {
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
    let process_env: BTreeMap<String, SensitiveString> =
        serde_json::from_slice(&fs::read(root.join("runner-mcp-env.json")).unwrap()).unwrap();
    assert_eq!(process_env, expected_env);
    assert_eq!(
        mcp.set_agent_environment(BTreeMap::new()),
        Err(AgentError::Failed),
        "the driver should have recorded the agent environment"
    );
    bounded(session.close()).await;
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
