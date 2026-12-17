//! The real process driver with a local, offline Claude fixture.

#[path = "machine_login/closed_input.rs"]
mod closed_input;
#[path = "machine_login/versions.rs"]
mod versions;

#[expect(
    dead_code,
    reason = "Only other integration test targets write fixtures"
)]
mod support;

use std::fs;
use std::path::PathBuf;

use runner_agents::{CLAUDE_VERSION, Driver};
use runner_core::protocol::credentials::{LoginKind, TurnCredential, TurnLoginKind};
use runner_core::protocol::ids::{CommandId, MessageId};
use runner_core::protocol::machine_login::MachineLogin;
use runner_core::protocol::turns::{Agent, CommitAuthor, UserMessage};
use runner_core::{
    AgentDriver, AgentError, AgentEvent, AgentInput, AgentSession, AgentStart, Settings,
};
use serde_json::json;
use tempfile::TempDir;

use self::support::{bounded, event, request, settings};

const ACCOUNT: &str = include_str!("fixtures/machine_login/claude_ai.json");
const API_KEY: &str = include_str!("fixtures/machine_login/api_key.json");
const LOGGED_OUT: &str = include_str!("fixtures/machine_login/logged_out.json");

#[tokio::test]
async fn machine_login_discovery_offers_the_claude_account() {
    let (directory, settings) = configured(true, ACCOUNT);
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(
        serde_json::to_value(driver.offers()).unwrap(),
        json!([{
            "agent": "claude",
            "version": CLAUDE_VERSION,
            "loginKinds": ["token", "api-key"],
            "machineLogin": {
                "loggedIn": true,
                "authMethod": "claude.ai",
                "apiProvider": "firstParty",
                "email": "reader@example.com",
                "subscriptionType": "max"
            }
        }])
    );
    assert_eq!(auth_calls(&directory), "auth status --json\n");
}

#[tokio::test]
async fn machine_login_off_skips_the_status_process() {
    let (directory, settings) = configured(false, ACCOUNT);
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(driver.offers()[0].machine_login, None);
    assert_eq!(
        bounded(driver.check_machine_login(Agent::Claude)).await,
        None
    );
    let error = fs::read_to_string(directory.path().join("auth-calls")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(
        bounded(driver.start(machine_request(&settings)))
            .await
            .err(),
        Some(AgentError::Unavailable)
    );
}

#[tokio::test]
async fn machine_login_refresh_replaces_the_logged_out_offer() {
    let (directory, settings) = configured(true, LOGGED_OUT);
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(
        driver.offers()[0].machine_login,
        Some(MachineLogin {
            logged_in: false,
            auth_method: Some("none".into()),
            api_provider: Some("firstParty".into()),
            ..MachineLogin::default()
        })
    );
    assert_eq!(
        bounded(driver.check_machine_login(Agent::Codex)).await,
        None
    );
    fs::write(directory.path().join("login-status.json"), API_KEY).unwrap();
    let expected = Some(MachineLogin {
        logged_in: true,
        auth_method: Some("api_key".into()),
        api_provider: Some("firstParty".into()),
        ..MachineLogin::default()
    });
    assert_eq!(
        bounded(driver.check_machine_login(Agent::Claude)).await,
        expected
    );
    assert_eq!(driver.offers()[0].machine_login, expected);
    assert_eq!(
        auth_calls(&directory),
        "auth status --json\nauth status --json\n"
    );
}

#[tokio::test]
async fn machine_login_invalid_status_counts_as_logged_out() {
    let (_directory, settings) = configured(true, "not JSON");
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(
        driver.offers()[0].machine_login,
        Some(MachineLogin::default())
    );
}

#[tokio::test]
async fn machine_turn_keeps_the_reader_environment_and_claude_settings() {
    let (directory, settings) = configured(true, ACCOUNT);
    fs::write(directory.path().join("machine-turn"), "").unwrap();
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    let session = bounded(driver.start(machine_request(&settings)))
        .await
        .unwrap();
    assert!(
        matches!(bounded(session.next()).await, Ok(Some(AgentEvent::Conversation(saved)))
            if saved.reference == "machine-fixture" && saved.login_kind == TurnLoginKind::Machine)
    );
    while !matches!(event(&*session).await, AgentEvent::Idle) {}
    session.close().await;
}

#[tokio::test]
async fn claude_login_errors_are_no_login_only_for_machine_turns() {
    for (error, expected) in [
        ("authentication_failed", AgentError::NoLogin),
        ("oauth_org_not_allowed", AgentError::NoLogin),
        ("cloud_credential_error", AgentError::NoLogin),
        ("authentication_failed", AgentError::Failed),
    ] {
        let (directory, settings) = configured(true, ACCOUNT);
        fs::write(directory.path().join("login-error"), error).unwrap();
        let request = if expected == AgentError::NoLogin {
            fs::write(directory.path().join("machine-turn"), "").unwrap();
            machine_request(&settings)
        } else {
            request(&settings, Agent::Claude, LoginKind::Token)
        };
        let driver = bounded(Driver::discover(&settings)).await.unwrap();
        let session = bounded(driver.start(request)).await.unwrap();
        assert_eq!(
            bounded(terminal_error(&*session)).await,
            Some(expected),
            "{error}"
        );
        session.close().await;
    }
}

#[tokio::test]
async fn input_after_a_machine_login_failure_returns_no_login() {
    let (directory, settings) = configured(true, ACCOUNT);
    fs::write(directory.path().join("machine-turn"), "").unwrap();
    fs::write(
        directory.path().join("login-error"),
        "authentication_failed",
    )
    .unwrap();
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    let session = bounded(driver.start(machine_request(&settings)))
        .await
        .unwrap();
    assert_eq!(
        bounded(terminal_error(&*session)).await,
        Some(AgentError::NoLogin)
    );

    let id = CommandId::new("follow-up").unwrap();
    let input = AgentInput {
        message: Some(UserMessage {
            id: MessageId::new("follow-up-message").unwrap(),
            text: "Continue.".into(),
        }),
        ..AgentInput::default()
    };
    assert_eq!(
        bounded(session.input(&id, &input)).await,
        Err(AgentError::NoLogin)
    );
    session.close().await;
}

#[tokio::test]
async fn codex_machine_turn_is_unavailable() {
    let directory = tempfile::tempdir().unwrap();
    let mut settings = settings(&directory);
    settings.agents.machine_login = true;
    settings.agents.codex.path =
        Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex.py"));
    let mut request = machine_request(&settings);
    request.choice.agent = Agent::Codex;
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(
        driver
            .offers()
            .iter()
            .map(|offer| offer.agent)
            .collect::<Vec<_>>(),
        [Agent::Codex]
    );
    assert_eq!(
        bounded(driver.start(request)).await.err(),
        Some(AgentError::Unavailable)
    );
}

fn configured(enabled: bool, status: &str) -> (TempDir, Settings) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let mut settings = settings(&directory);
    settings.agents.claude.path =
        Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude_machine.py"));
    let file = root.join("agent.env");
    let reader_config = root.join("reader-config");
    fs::write(
        &file,
        format!(
            "ANTHROPIC_API_KEY=fixture-api-key\nCLAUDE_CONFIG_DIR={}\nGH_TOKEN=fixture-git-token\n\
             ANTHROPIC_CONFIG_DIR=reader-profiles\nANTHROPIC_PROFILE=reader\n\
             CLAUDE_CODE_PROMPT_CACHE_TTL=reader-ttl\nAGENT_RUNNER_X=fixture\nCLAUDECODE=fixture\n",
            reader_config.display()
        ),
    )
    .unwrap();
    fs::write(root.join("login-status.json"), status).unwrap();
    settings.agents.env_file = Some(file);
    settings.agents.machine_login = enabled;
    (directory, settings)
}

fn auth_calls(directory: &TempDir) -> String {
    fs::read_to_string(directory.path().join("auth-calls")).unwrap()
}

fn machine_request(settings: &Settings) -> AgentStart {
    let mut request = request(settings, Agent::Claude, LoginKind::Token);
    request.credential = TurnCredential::Machine;
    request.commit_author = Some(CommitAuthor {
        name: "Fixture Author".into(),
        email: "fixture@example.test".into(),
    });
    request
}

async fn terminal_error(session: &dyn AgentSession) -> Option<AgentError> {
    loop {
        match session.next().await {
            Err(error) => return Some(error),
            Ok(None) => return None,
            Ok(Some(_)) => {}
        }
    }
}
