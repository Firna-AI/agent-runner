//! Continue a saved Codex conversation using the provider's restore operations.

use std::fs;

use runner_core::protocol::credentials::{LoginKind, TurnLoginKind};
use runner_core::protocol::turns::Agent;
use runner_core::{AgentDriver, AgentError, AgentEvent, Conversation, ReplyOutput};

use super::{bounded, configured, event, request};

#[tokio::test]
async fn codex_resumes_a_saved_thread_on_the_same_provider() {
    assert_restored("resume", "old-thread").await;
}

#[tokio::test]
async fn codex_forks_after_resume_reports_a_provider_mismatch() {
    assert_restored("mismatch-fallback", "fallback-fork").await;
}

#[tokio::test]
async fn codex_reports_resume_failed_when_resume_is_refused() {
    assert_refused("refuse-resume").await;
}

#[tokio::test]
async fn codex_reports_resume_failed_when_fork_is_refused() {
    assert_refused("refuse-fork").await;
}

async fn assert_restored(mode: &str, reference: &str) {
    let dir = tempfile::tempdir().unwrap();
    let (driver, settings) = configured(&dir).await;
    fs::write(dir.path().join("codex-restore-mode"), mode).unwrap();
    let session = bounded(driver.start(saved(&settings))).await.unwrap();
    let conversation = bounded(session.next()).await;
    assert!(
        matches!(conversation, Ok(Some(AgentEvent::Conversation(saved)))
        if saved.reference == reference && saved.login_kind == TurnLoginKind::ApiKey),
        "expected conversation {reference} for {mode}"
    );
    assert!(
        matches!(event(&*session).await, AgentEvent::Output(ReplyOutput::Completed { text, .. })
        if text == "Continued conversation"),
        "{mode}"
    );
    assert!(matches!(event(&*session).await, AgentEvent::Idle), "{mode}");
    assert!(bounded(session.close()).await.events.is_empty());
}

async fn assert_refused(mode: &str) {
    let dir = tempfile::tempdir().unwrap();
    let (driver, settings) = configured(&dir).await;
    fs::write(dir.path().join("codex-restore-mode"), mode).unwrap();
    let session = bounded(driver.start(saved(&settings))).await.unwrap();
    assert!(
        matches!(bounded(session.next()).await, Err(AgentError::ResumeFailed)),
        "{mode}"
    );
    assert!(bounded(session.close()).await.events.is_empty());
}

fn saved(settings: &runner_core::Settings) -> runner_core::AgentStart {
    let mut request = request(settings, Agent::Codex, LoginKind::ApiKey);
    request.choice.model = "saved-conversation".into();
    request.conversation = Some(Conversation {
        reference: "old-thread".into(),
        login_kind: TurnLoginKind::ApiKey,
    });
    request
}
