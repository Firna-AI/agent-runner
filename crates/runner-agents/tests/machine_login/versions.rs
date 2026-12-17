//! Discover and run a later version of the Claude machine fixture.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use runner_agents::Driver;
use runner_core::protocol::credentials::{LoginKind, TurnLoginKind};
use runner_core::protocol::turns::Agent;
use runner_core::{AgentDriver, AgentError, AgentEvent, Settings};
use serde_json::json;
use tempfile::TempDir;

use super::support::{bounded, event, request};
use super::{ACCOUNT, configured, machine_request};

#[tokio::test]
async fn later_claude_runs_only_machine_turns() {
    let (directory, settings) = configured_later(true);
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(
        serde_json::to_value(driver.offers()).unwrap(),
        json!([{
            "agent": "claude",
            "version": "2.5.0",
            "loginKinds": [],
            "machineLogin": {
                "loggedIn": true,
                "authMethod": "claude.ai",
                "apiProvider": "firstParty",
                "email": "reader@example.com",
                "subscriptionType": "max"
            }
        }])
    );
    let gateway = request(&settings, Agent::Claude, LoginKind::Token);
    assert_eq!(
        bounded(driver.start(gateway)).await.err(),
        Some(AgentError::Unavailable)
    );

    fs::write(directory.path().join("machine-turn"), "").unwrap();
    let session = bounded(driver.start(machine_request(&settings)))
        .await
        .unwrap();
    assert!(
        matches!(bounded(session.next()).await, Ok(Some(AgentEvent::Conversation(saved)))
            if saved.reference == "machine-fixture" && saved.login_kind == TurnLoginKind::Machine)
    );
    while !matches!(event(&*session).await, AgentEvent::Idle) {}
    bounded(session.close()).await;
}

#[tokio::test]
async fn machine_login_off_rejects_later_claude() {
    let (directory, settings) = configured_later(false);
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(driver.offers(), []);
    let error = fs::read_to_string(directory.path().join("auth-calls")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}

fn configured_later(enabled: bool) -> (TempDir, Settings) {
    let (directory, mut settings) = configured(enabled, ACCOUNT);
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    settings.agents.claude.path = Some(fixtures.join("claude_machine_later.py"));
    (directory, settings)
}
