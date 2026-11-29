//! Codex ownership of accepted steering through interrupts and close.

use std::future::poll_fn;
use std::task::Poll;

use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::ids::{CommandId, NoticeId};
use runner_core::protocol::turns::{Agent, Notice};
use runner_core::{
    AgentDriver, AgentEvent, AgentInput, AgentSession, InputDisposition, ReplyOutput,
};

use super::{bounded, configured, event, idle_notes, input, request};

#[tokio::test]
async fn codex_holds_notes_between_replies() {
    for (mode, next_message) in [
        ("idle-notes", false),
        ("idle-notes", true),
        ("idle-note-steer", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (driver, settings) = configured(&dir).await;
        let mut request = request(&settings, Agent::Codex, LoginKind::ApiKey);
        request.choice.model = mode.into();
        let session = bounded(driver.start(request)).await.unwrap();
        idle_notes::assert_held(&*session, next_message).await;
    }
}

#[tokio::test]
async fn codex_interrupt_returns_unconsumed_steering_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let (session, waiting) = accepted_inputs(&dir).await;
    assert_eq!(
        bounded(session.interrupt()).await,
        Ok((Vec::new(), waiting))
    );
    assert!(bounded(session.close()).await.unconsumed.is_empty());
}

#[tokio::test]
async fn codex_close_returns_unconsumed_steering_when_interrupt_wait_is_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let (session, waiting) = accepted_inputs(&dir).await;
    let mut interruption = Box::pin(session.interrupt());
    poll_fn(|cx| {
        assert!(interruption.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    while !matches!(event(&*session).await, AgentEvent::Idle) {}
    drop(interruption);
    assert_eq!(bounded(session.close()).await.unconsumed, waiting);
}

async fn accepted_inputs(dir: &tempfile::TempDir) -> (Box<dyn AgentSession>, Vec<CommandId>) {
    let (driver, settings) = configured(dir).await;
    let mut request = request(&settings, Agent::Codex, LoginKind::ApiKey);
    request.choice.model = "input-ownership".into();
    let session = bounded(driver.start(request)).await.unwrap();
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Conversation(_)
    ));
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Output(ReplyOutput::Delta { .. })
    ));
    let waiting =
        ["command-for-message", "command-for-notice"].map(|id| CommandId::new(id).unwrap());
    let notice = AgentInput {
        notices: vec![Notice {
            id: NoticeId::new("waiting-note").unwrap(),
            text: "Waiting two.".into(),
        }],
        ..Default::default()
    };
    for (command, offered) in [
        (
            CommandId::new("consumed").unwrap(),
            input("consumed-message", "Consumed."),
        ),
        (waiting[0].clone(), input("waiting-message", "Waiting one.")),
        (waiting[1].clone(), notice),
    ] {
        assert_eq!(
            bounded(session.input(&command, &offered)).await,
            Ok(InputDisposition::Accepted)
        );
    }
    (session, waiting.to_vec())
}
