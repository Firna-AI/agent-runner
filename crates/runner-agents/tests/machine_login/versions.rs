//! Discover and run other versions of the Claude machine fixture.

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
async fn other_claude_versions_run_only_machine_turns() {
    for (fixture, version) in [
        ("claude_machine_later.py", "2.5.0"),
        ("claude_machine_build.py", "2.1.318+local"),
    ] {
        let (directory, settings) = configured_with(fixture, true);
        let driver = bounded(Driver::discover(&settings)).await.unwrap();
        assert_eq!(
            serde_json::to_value(driver.offers()).unwrap(),
            json!([{
                "agent": "claude",
                "version": version,
                "loginKinds": [],
                "machineLogin": {
                    "loggedIn": true,
                    "authMethod": "claude.ai",
                    "apiProvider": "firstParty",
                    "email": "reader@example.com",
                    "subscriptionType": "max"
                }
            }]),
            "{fixture}"
        );
        let gateway = request(&settings, Agent::Claude, LoginKind::Token);
        assert_eq!(
            bounded(driver.start(gateway)).await.err(),
            Some(AgentError::Unavailable),
            "{fixture}"
        );

        fs::write(directory.path().join("machine-turn"), "").unwrap();
        let session = bounded(driver.start(machine_request(&settings)))
            .await
            .unwrap();
        assert!(
            matches!(bounded(session.next()).await, Ok(Some(AgentEvent::Conversation(saved)))
                if saved.reference == "machine-fixture" && saved.login_kind == TurnLoginKind::Machine),
            "{fixture}"
        );
        while !matches!(event(&*session).await, AgentEvent::Idle) {}
        bounded(session.close()).await;
    }
}

#[tokio::test]
async fn machine_login_off_rejects_later_claude() {
    let (directory, settings) = configured_with("claude_machine_later.py", false);
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    assert_eq!(driver.offers(), []);
    let error = fs::read_to_string(directory.path().join("auth-calls")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}

fn configured_with(fixture: &str, enabled: bool) -> (TempDir, Settings) {
    let (directory, mut settings) = configured(enabled, ACCOUNT);
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    settings.agents.claude.path = Some(fixtures.join(fixture));
    (directory, settings)
}
