//! Launch configuration for the runner's MCP server and Git credential helper.

mod support;

#[path = "support/codex_config.rs"]
mod codex_config;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use runner_agents::Driver;
use runner_core::protocol::credentials::{LoginKind, TurnCredential};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::{Agent, McpServer};
use runner_core::{AgentDriver, AgentError, AgentEvent, HelperCommands, RunnerMcp, Settings};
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
}

#[tokio::test]
async fn codex_project_cannot_override_the_reserved_server_or_git_environment() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("fixture.project");
    let working = project.join("nested");
    for directory in [&project, &working] {
        let config = directory.join(".codex");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("config.toml"),
            include_str!("fixtures/codex_project.toml"),
        )
        .unwrap();
    }

    let mut settings = fixture_settings(Agent::Codex, &dir);
    settings.roots[0].path = working.clone();
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    let mut request = request(&settings, Agent::Codex, LoginKind::ApiKey);
    request.choice.model = "git-credentials".into();
    let TurnCredential::Gateway(credential) = &mut request.credential else {
        panic!("expected a gateway turn");
    };
    credential.git_credential_url = Some("https://gateway.example/v1/git/credential".into());
    let mcp = request.runner_mcp.clone();
    let session = bounded(driver.start(request)).await.unwrap();
    while !matches!(event(&*session).await, AgentEvent::Idle) {}

    let effective = codex_config::effective(&working, &project);
    let server = &effective["mcp_servers"][RunnerMcp::NAME];
    assert_eq!(server["command"].as_str(), mcp.command().to_str());
    assert_eq!(server["enabled"].as_bool(), Some(true));
    assert_eq!(
        server["args"].as_array().unwrap(),
        &[toml::Value::from("mcp")]
    );
    let env: BTreeMap<String, SensitiveString> = server["env"].clone().try_into().unwrap();
    assert_eq!(env, mcp.env());
    assert_eq!(effective.get("shell_environment_policy"), None);
    let options = fs::read_to_string(working.join("codex-launch-options.json")).unwrap();
    assert!(!options.contains(mcp.env()["AGENT_RUNNER_KEY"].expose()));
    bounded(session.close()).await;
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
        r#"{"mcpServers":{"agent-runner":{"command":"untrusted"},"computer":{"command":"fixture-computer","args":["stdio"]}}}"#,
    )
    .unwrap();
    settings.agents.mcp_file = Some(mcp_file);
    settings.agents.mcp_entries = vec![RunnerMcp::NAME.into(), "computer".into()];
    let env_file = root.join("environment");
    fs::write(
        &env_file,
        "AGENT_RUNNER_SOCKET=wrong\nAGENT_RUNNER_KEY=wrong\nexport FIXTURE_FLAG='with spaces'\n",
    )
    .unwrap();
    settings.agents.env_file = Some(env_file);

    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    let mut request = request(&settings, agent, LoginKind::ApiKey);
    request.choice.model = "mcp-registration".into();
    request.runner_mcp = RunnerMcp::with_helpers(
        HelperCommands::new(request.runner_mcp.command().to_owned()).with_mcp_args([
            "agent",
            "--runner-helper",
            "mcp",
        ]),
        request.runner_mcp.socket_path().to_owned(),
    );
    let mcp = request.runner_mcp.clone();
    let expected_env = mcp.env();
    let session = bounded(driver.start(request)).await.unwrap();
    while !matches!(event(&*session).await, AgentEvent::Idle) {}

    let config = read_config(root, agent);
    assert_eq!(
        config.mcp_servers.get("computer"),
        Some(&McpServer::Stdio {
            command: "fixture-computer".into(),
            args: vec![SensitiveString::new("stdio")],
            env: BTreeMap::new(),
        })
    );
    let McpServer::Stdio { command, args, env } = &config.mcp_servers[RunnerMcp::NAME] else {
        panic!("expected a stdio server");
    };
    assert_eq!(command, mcp.command().to_str().unwrap());
    assert_eq!(
        args.iter().map(SensitiveString::expose).collect::<Vec<_>>(),
        ["agent", "--runner-helper", "mcp"]
    );
    assert_eq!(env, &expected_env);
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
    settings.agents.env_file = Some(env_file.clone());
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    let key = "credential.https://github.com.helper";
    let helper = format!(
        "!'{}'\\''s ! executable' 'agent' '--runner-helper' 'git-credential'",
        root.join("runner").display()
    );
    let reset = format!("{key}\n\0{key}\n{helper}\0");
    let legacy = format!("{key}\n\0{key}\nfixture-override\0");
    let parameters = "'credential.https://github.com.helper'='' 'credential.https://github.com.helper'='fixture-override'";
    let route = Some("https://gateway.example/v1/git/credential");
    for (route, parameters, expected) in [
        (route, "", reset.clone()),
        (route, parameters, format!("{legacy}{reset}")),
        (None, "", String::new()),
        (None, parameters, legacy),
    ] {
        fs::write(
            &env_file,
            format!(
                "GIT_CONFIG_COUNT=2\nGIT_CONFIG_KEY_0=user.email\nGIT_CONFIG_VALUE_0=fixture@example.test\nGIT_CONFIG_KEY_1=credential.helper\nGIT_CONFIG_VALUE_1=fixture-legacy\nGIT_CONFIG_PARAMETERS=\"{parameters}\"\n"
            ),
        )
        .unwrap();
        let mut request = request(&settings, agent, LoginKind::ApiKey);
        request.choice.model = "git-credentials".into();
        let TurnCredential::Gateway(credential) = &mut request.credential else {
            panic!("expected a gateway turn");
        };
        credential.git_credential_url = route.map(str::to_owned);
        request.runner_mcp = RunnerMcp::with_helpers(
            HelperCommands::new(root.join("runner's ! executable")).with_git_credential_args([
                "agent",
                "--runner-helper",
                "git-credential",
            ]),
            request.runner_mcp.socket_path().to_owned(),
        );
        let mcp = request.runner_mcp.clone();
        let session = bounded(driver.start(request)).await.unwrap();
        while !matches!(event(&*session).await, AgentEvent::Idle) {}

        let environment: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(root.join("git-config-env.json")).unwrap()).unwrap();
        let git = Command::new("git")
            .current_dir(root)
            .env_clear()
            .envs(environment)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "config",
                "--null",
                "--get-regexp",
                r"^(user\.email|credential\..*helper)$",
            ])
            .output()
            .unwrap();
        assert!(
            git.status.success(),
            "{}",
            String::from_utf8_lossy(&git.stderr)
        );
        assert_eq!(
            String::from_utf8(git.stdout).unwrap(),
            format!(
                "user.email\nfixture@example.test\0credential.helper\nfixture-legacy\0{expected}"
            ),
            "Git route {route:?}, inherited parameters {parameters:?}"
        );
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
