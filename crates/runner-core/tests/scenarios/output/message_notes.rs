//! App notes given inside a `message` command.

use std::sync::Arc;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use runner_core::protocol::turns::{MessageCommand, Notice, UserMessage};
use runner_core::{AgentEvent, InputDisposition, MemoryDisk, Services};

use crate::support::{Call, Host, ScriptedDriver, begin_stdio, bounded, builtin, send_raw, turn};

fn note(id: &str) -> Notice {
    Notice {
        id: NoticeId::new(id).unwrap(),
        text: format!("App note {id}"),
    }
}

#[tokio::test]
async fn a_message_gives_its_unread_notes_to_the_agent_in_the_same_input() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let read_note = note("first");
    let context = note("context");
    let mut command = turn("thread", "message-notes");
    command.notices = Some(vec![read_note.clone()]);
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(command.clone()))).await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));
    agent.event(AgentEvent::InputConsumed {
        command_id: None,
        notices: vec![read_note.id.clone()],
    });
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::NoticeRead(event) if event.notice_ids == vec![read_note.id.clone()])
    );

    let message = UserMessage {
        id: MessageId::new("steer").unwrap(),
        text: "Make this bigger".to_owned(),
    };
    let steer = MessageCommand {
        command_id: CommandId::new("steer-command").unwrap(),
        thread_id: command.thread_id.clone(),
        turn_id: command.turn_id.clone(),
        message: message.clone(),
        attachments: None,
        notices: Some(vec![read_note, context.clone()]),
    };
    send_raw(&mut writer, BuiltinCommand::Message(steer)).await;
    assert!(
        matches!(agent.call().await, Call::Input(input, InputDisposition::Accepted)
            if input.message == Some(message.clone()) && input.notices == vec![context.clone()])
    );
    agent.event(AgentEvent::InputConsumed {
        command_id: Some(CommandId::new("steer-command").unwrap()),
        notices: vec![context.id.clone()],
    });
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::NoticeRead(event) if event.notice_ids == vec![context.id.clone()])
    );
    agent.event(AgentEvent::Idle);
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnCompleted(_)
    ));
    host.shutdown().await;
}
