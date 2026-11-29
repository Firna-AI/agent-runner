//! Observe held app notes through the driver session and its input receipts.

use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use runner_core::protocol::turns::{Notice, UserMessage};
use runner_core::{AgentEvent, AgentInput, AgentSession, InputDisposition, ReplyOutput};

use crate::support::{bounded, event};

pub(crate) async fn assert_held(session: &dyn AgentSession, next_message: bool) {
    while !matches!(event(session).await, AgentEvent::Output(ReplyOutput::Completed { text, .. })
        if text == "Initial reply.")
    {}

    let [first, second, user] =
        ["first-note", "second-note", "next-user"].map(|id| CommandId::new(id).unwrap());
    let [first_note, second_note, own_note] =
        ["note-a", "note-b", "note-c"].map(|id| NoticeId::new(id).unwrap());
    offer_note(session, &first, notice(&first_note, "First")).await;
    loop {
        match bounded(session.next()).await {
            Ok(Some(AgentEvent::Idle)) => break,
            Ok(Some(AgentEvent::InputsAnswered(_) | AgentEvent::InputReady)) => {}
            Err(error) => {
                panic!("expected the original Idle after holding the notes, got {error:?}")
            }
            _ => panic!("expected the original Idle and no note consumption"),
        }
    }
    offer_note(session, &second, notice(&second_note, "Second")).await;

    if next_message {
        let input = AgentInput {
            message: Some(UserMessage {
                id: MessageId::new("next").unwrap(),
                text: "Next user message.".into(),
            }),
            notices: vec![notice(&own_note, "With message")],
            ..Default::default()
        };
        assert_eq!(
            bounded(session.input(&user, &input)).await,
            Ok(InputDisposition::Accepted)
        );
        let mut receipts = Vec::new();
        loop {
            match event(session).await {
                AgentEvent::InputConsumed {
                    command_id,
                    notices,
                } => receipts.push((command_id, notices)),
                AgentEvent::Output(ReplyOutput::Completed { text, answers, .. }) => {
                    assert_eq!(text, "Next reply.");
                    assert_eq!(answers, [MessageId::new("next").unwrap()]);
                    break;
                }
                _ => panic!("expected note receipts followed by the next reply"),
            }
        }
        assert_eq!(
            receipts,
            [
                (Some(first), vec![first_note]),
                (Some(second), vec![second_note]),
                (Some(user), vec![own_note])
            ]
        );
        assert!(bounded(session.close()).await.unconsumed.is_empty());
    } else {
        let closed = bounded(session.close()).await;
        assert_eq!(closed.unconsumed, [first, second]);
        assert!(closed.events.is_empty());
    }
}

fn notice(id: &NoticeId, text: &str) -> Notice {
    Notice {
        id: id.clone(),
        text: text.into(),
    }
}

async fn offer_note(session: &dyn AgentSession, command: &CommandId, note: Notice) {
    let input = AgentInput {
        notices: vec![note],
        ..Default::default()
    };
    assert_eq!(
        bounded(session.input(command, &input)).await,
        Ok(InputDisposition::Accepted)
    );
}
