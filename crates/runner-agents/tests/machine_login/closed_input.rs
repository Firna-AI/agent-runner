//! Preserve a Claude login failure when a request finds the input closed.

use std::fs;

use runner_agents::Driver;
use runner_core::protocol::ids::{CommandId, MessageId};
use runner_core::protocol::turns::{AgentChoice, UserMessage};
use runner_core::{
    AgentDriver, AgentError, AgentEvent, AgentInput, AgentSession, InputDisposition,
};
use tempfile::TempDir;

use super::support::{bounded, event};
use super::{ACCOUNT, configured, machine_request, terminal_error};

#[tokio::test]
async fn machine_input_defers_when_claude_closes_its_input() {
    let (directory, session, _) = start("closed-input").await;
    while !matches!(event(&*session).await, AgentEvent::InputReady) {}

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
        Ok(InputDisposition::Deferred)
    );
    fs::write(directory.path().join("release-result"), "").unwrap();
    assert_eq!(
        bounded(terminal_error(&*session)).await,
        Some(AgentError::NoLogin)
    );
    bounded(session.close()).await;
}

#[tokio::test]
async fn machine_settings_reads_the_login_failure_after_a_closed_write() {
    let (_directory, session, mut choice) = start("closed-control-input").await;
    while !matches!(event(&*session).await, AgentEvent::Conversation(_)) {}

    choice.model = "changed-model".into();
    assert_eq!(
        bounded(session.settings(&choice)).await,
        Err(AgentError::NoLogin)
    );
    bounded(session.close()).await;
}

async fn start(mode: &str) -> (TempDir, Box<dyn AgentSession>, AgentChoice) {
    let (directory, settings) = configured(true, ACCOUNT);
    fs::write(directory.path().join("machine-turn"), "").unwrap();
    fs::write(
        directory.path().join("login-error"),
        "authentication_failed",
    )
    .unwrap();
    fs::write(directory.path().join(mode), "").unwrap();
    let request = machine_request(&settings);
    let choice = request.choice.clone();
    let driver = bounded(Driver::discover(&settings)).await.unwrap();
    let session = bounded(driver.start(request)).await.unwrap();
    (directory, session, choice)
}
