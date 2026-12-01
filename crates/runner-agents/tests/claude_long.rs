//! Steering, background waits, child runs and continuation on one Claude pipe.

#[path = "support/idle_notes.rs"]
mod idle_notes;
mod support;

use std::path::Path;

use runner_agents::Driver;
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use runner_core::protocol::turns::{Agent, Effort, Notice, UserMessage};
use runner_core::{
    AgentDriver, AgentError, AgentEvent, AgentInput, AgentSession, ChildEvent, InputDisposition,
    ReplyOutput,
};

use support::{bounded, event, fixture, request, settings};

async fn start(dir: &Path, temp: &tempfile::TempDir, model: &str) -> Box<dyn AgentSession> {
    let mut settings = settings(temp);
    settings.agents.claude.path = Some(fixture(
        &dir.join("claude"),
        include_str!("fixtures/claude_long.py"),
    ));
    let driver = Driver::discover(&settings).await.unwrap();
    let mut request = request(&settings, Agent::Claude, LoginKind::ApiKey);
    request.choice.model = model.into();
    request.initial.notices.push(Notice {
        id: NoticeId::new("queued-note").unwrap(),
        text: "An unread note.".into(),
    });
    bounded(driver.start(request)).await.unwrap()
}

#[tokio::test]
async fn claude_holds_notes_between_replies() {
    for next_message in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let session = start(dir.path(), &dir, "idle-notes").await;
        idle_notes::assert_held(&*session, next_message).await;
    }
}

#[tokio::test]
async fn claude_steers_a_reply_and_waits_for_fresh_idle_after_background_work() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &dir, "long").await;
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Conversation(_)
    ));
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Output(ReplyOutput::Thinking)
    ));
    let mut choice = request(&settings(&dir), Agent::Claude, LoginKind::ApiKey).choice;
    choice.model = "changed".into();
    choice.effort = Effort::None;
    choice.fast = false;
    assert_eq!(bounded(session.settings(&choice)).await, Ok(()));
    let input = AgentInput {
        message: Some(UserMessage {
            id: MessageId::new("steered").unwrap(),
            text: "Next input.".into(),
        }),
        ..Default::default()
    };
    assert_eq!(
        bounded(session.input(&CommandId::new("steer").unwrap(), &input)).await,
        Ok(InputDisposition::Accepted)
    );
    let mut seen = Vec::new();
    loop {
        match event(&*session).await {
            AgentEvent::Output(ReplyOutput::Completed { text, answers, .. }) => {
                let ids = answers.iter().map(|id| id.as_str()).collect::<Vec<_>>();
                seen.push(format!("{text}:{}", ids.join(",")));
            }
            AgentEvent::Child(ChildEvent::Started {
                choice,
                description,
                ..
            }) => {
                seen.push(format!("{}:{}", choice.model, description.unwrap()));
            }
            AgentEvent::Child(ChildEvent::Output {
                output: ReplyOutput::Completed { text, .. },
                ..
            }) => seen.push(text),
            AgentEvent::Child(ChildEvent::Exited { error, .. }) => {
                seen.push(format!("child:{error:?}"))
            }
            AgentEvent::Idle => break,
            _ => {}
        }
    }
    assert_eq!(
        seen,
        [
            "changed:Inspect files",
            "Child reply",
            "child:None",
            "Combined reply:first-message,steered",
            "Wake-up reply:",
        ]
    );
    bounded(session.interrupt()).await.unwrap();
    bounded(session.close()).await;
}

#[tokio::test]
async fn claude_interrupt_reports_waiting_user_messages_by_their_runner_ids() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &dir, "queued-interrupt").await;
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Conversation(_)
    ));
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Output(ReplyOutput::Thinking)
    ));
    let queued = [
        MessageId::new("waiting-one").unwrap(),
        MessageId::new("waiting-two").unwrap(),
    ];
    for id in &queued {
        let input = AgentInput {
            message: Some(UserMessage {
                id: id.clone(),
                text: id.as_str().to_owned(),
            }),
            ..Default::default()
        };
        assert_eq!(
            bounded(session.input(&CommandId::new(id.as_str()).unwrap(), &input)).await,
            Ok(InputDisposition::Accepted)
        );
    }
    let (retained, unconsumed) = bounded(session.interrupt()).await.unwrap();
    assert_eq!(retained, queued);
    assert!(unconsumed.is_empty());
    let mut text_replies = Vec::new();
    let mut answered = Vec::new();
    loop {
        match event(&*session).await {
            AgentEvent::Output(ReplyOutput::Completed { answers, .. }) => {
                text_replies.extend(answers);
            }
            AgentEvent::InputsAnswered(ids) => answered.extend(ids),
            AgentEvent::Idle => break,
            _ => {}
        }
    }
    assert_eq!(text_replies, [queued[0].clone()]);
    assert_eq!(answered, queued);
    bounded(session.close()).await;
}

#[tokio::test]
async fn claude_interrupt_before_first_reply_keeps_steering_in_core() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &dir, "prewait-interrupt").await;
    assert!(matches!(
        event(&*session).await,
        AgentEvent::Conversation(_)
    ));
    let id = MessageId::new("after-interrupt").unwrap();
    let input = AgentInput {
        message: Some(UserMessage {
            id: id.clone(),
            text: "After interrupt.".into(),
        }),
        ..Default::default()
    };
    let command = CommandId::new("after-interrupt").unwrap();
    assert_eq!(
        bounded(session.input(&command, &input)).await,
        Ok(InputDisposition::Deferred)
    );
    assert_eq!(
        bounded(session.interrupt()).await,
        Ok((Vec::new(), Vec::new()))
    );
    loop {
        match event(&*session).await {
            AgentEvent::InputReady => break,
            AgentEvent::InputConsumed { .. } => {}
            _ => panic!("Claude became idle before allowing the waiting input"),
        }
    }
    assert_eq!(
        bounded(session.input(&command, &input)).await,
        Ok(InputDisposition::Accepted)
    );
    let mut completed = Vec::new();
    loop {
        match event(&*session).await {
            AgentEvent::InputsAnswered(ids) => completed.extend(ids),
            AgentEvent::Idle => break,
            _ => {}
        }
    }
    assert_eq!(completed, [id]);
    bounded(session.close()).await;
}

#[tokio::test]
async fn claude_close_preserves_completed_text_after_an_empty_interrupt_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &dir, "interrupt-during-tool").await;
    loop {
        match event(&*session).await {
            AgentEvent::Output(ReplyOutput::Tool(_)) => break,
            AgentEvent::Idle => panic!("Claude became idle before the tool ran"),
            _ => {}
        }
    }
    assert_eq!(
        bounded(session.interrupt()).await,
        Ok((Vec::new(), Vec::new()))
    );
    let closed = bounded(session.close()).await;
    let completed = closed
        .events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Output(reply @ ReplyOutput::Completed { .. }) => Some(reply),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(matches!(
        completed.as_slice(),
        [ReplyOutput::Completed { id, text, answers }]
            if id.as_str() == "before-tool"
                && text == "Text before the tool."
                && answers == &[MessageId::new("first-message").unwrap()]
    ));
}

#[tokio::test]
async fn claude_retries_one_dropped_reply_with_a_hidden_message() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &dir, "drop").await;
    let outcome = loop {
        match bounded(session.next()).await {
            Ok(Some(AgentEvent::Idle)) => panic!("Claude became idle before the continuation"),
            Ok(Some(_)) => {}
            Ok(None) => panic!("Claude closed without a failure"),
            Err(error) => break error,
        }
    };
    assert_eq!(outcome, AgentError::AnswerDropped);
    assert!(dir.path().join("continuation-seen").is_file());
    bounded(session.close()).await;
}

#[tokio::test]
async fn claude_leaves_a_note_unread_after_an_untagged_startup_failure() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path(), &dir, "startup-error").await;
    let event = bounded(session.next()).await;
    assert!(
        matches!(event, Err(AgentError::Failed)),
        "expected the failure before any note receipt"
    );
    assert!(bounded(session.close()).await.events.is_empty());
}
