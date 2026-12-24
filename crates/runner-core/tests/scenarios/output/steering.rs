//! Ordered steering and notes across replies and turns.

use std::sync::Arc;

use runner_core::protocol::commands::{BuiltinCommand, CommandIdentity};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::{
    Effort, MessageCommand, Notice, NoticeCommand, SettingsCommand, UserMessage,
};
use runner_core::{AgentEvent, InputDisposition, MemoryDisk, ReplyOutput, Services};
use runner_receiver::MemoryStore;

use crate::support::{
    Call, Host, ScriptedDriver, begin_stdio, bounded, builtin, choice, control, event, ready, send,
    send_raw, turn,
};

fn note(id: &str) -> Notice {
    Notice {
        id: NoticeId::new(id).unwrap(),
        text: format!("App note {id}"),
    }
}

#[tokio::test]
async fn interrupt_resumes_waiting_inputs_in_order_and_stops_once_the_queue_is_empty() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let command = turn("thread", "steer");
    send(&backend, BuiltinCommand::Turn(Box::new(command.clone()))).await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    agent.defer(true);

    let input = MessageCommand {
        command_id: CommandId::new("extra-input").unwrap(),
        thread_id: command.thread_id.clone(),
        turn_id: command.turn_id.clone(),
        message: UserMessage {
            id: MessageId::new("message-extra").unwrap(),
            text: "Second input".to_owned(),
        },
        attachments: None,
        notices: None,
    };
    send(&backend, BuiltinCommand::Message(input.clone())).await;
    assert!(
        matches!(agent.call().await, Call::Input(call, InputDisposition::Deferred) if call.message == Some(input.message.clone()))
    );
    let settings = SettingsCommand {
        command_id: CommandId::new("change-settings").unwrap(),
        thread_id: command.thread_id.clone(),
        choice: runner_core::protocol::turns::AgentChoice {
            model: "other-model".to_owned(),
            effort: Effort::High,
            fast: true,
            ..choice()
        },
    };
    send(&backend, BuiltinCommand::Settings(settings.clone())).await;
    assert!(matches!(agent.call().await, Call::Settings(choice) if choice == settings.choice));
    agent.defer(false);
    send(
        &backend,
        BuiltinCommand::Interrupt(control("cut-reply", &command)),
    )
    .await;
    assert!(matches!(agent.call().await, Call::Interrupt));
    assert!(
        matches!(agent.call().await, Call::Input(call, InputDisposition::Accepted) if call.message == Some(input.message.clone()))
    );
    let answers = vec![command.message.id.clone(), input.message.id.clone()];
    agent.event(AgentEvent::Output(ReplyOutput::Completed {
        id: MessageId::new("reply").unwrap(),
        text: "Both inputs".to_owned(),
        answers: answers.clone(),
    }));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::AssistantCompleted(reply) if reply.user_message_ids == answers)
    );

    send(
        &backend,
        BuiltinCommand::Interrupt(control("stop-reply", &command)),
    )
    .await;
    assert!(matches!(agent.call().await, Call::Interrupt));
    assert!(matches!(agent.call().await, Call::Close));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.state == TurnEndState::Stopped && end.user_message_ids == answers)
    );
    let mut late = input;
    late.command_id = CommandId::new("late-message").unwrap();
    send(&backend, BuiltinCommand::Message(late)).await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::RunnerWarning(warning) if warning.diagnostic.code.as_str() == "turn_not_running")
    );
    host.shutdown().await;
}

#[tokio::test]
async fn interrupt_keeps_driver_queued_messages_until_each_reply_completes() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let command = turn("thread", "interrupt-with-driver-queue");
    send(&backend, BuiltinCommand::Turn(Box::new(command.clone()))).await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));

    let queued = [
        MessageId::new("waiting-one").unwrap(),
        MessageId::new("waiting-two").unwrap(),
    ];
    for id in &queued {
        let message = UserMessage {
            id: id.clone(),
            text: "Waiting input".to_owned(),
        };
        send(
            &backend,
            BuiltinCommand::Message(MessageCommand {
                command_id: CommandId::new(id.as_str()).unwrap(),
                thread_id: command.thread_id.clone(),
                turn_id: command.turn_id.clone(),
                message: message.clone(),
                attachments: None,
                notices: None,
            }),
        )
        .await;
        assert!(
            matches!(agent.call().await, Call::Input(input, InputDisposition::Accepted) if input.message == Some(message))
        );
    }

    agent.report_queued_on_interrupt(queued.to_vec()).await;
    send(
        &backend,
        BuiltinCommand::Interrupt(control("cut-first-reply", &command)),
    )
    .await;
    assert!(matches!(agent.call().await, Call::Interrupt));
    send(
        &backend,
        BuiltinCommand::Settings(SettingsCommand {
            command_id: CommandId::new("change-after-interrupt").unwrap(),
            thread_id: command.thread_id.clone(),
            choice: choice(),
        }),
    )
    .await;
    assert!(
        matches!(agent.call().await, Call::Settings(_)),
        "the agent closed before the queued replies"
    );
    agent.event(AgentEvent::Idle);
    agent.event(AgentEvent::Output(ReplyOutput::Completed {
        id: MessageId::new("reply-to-waiting-one").unwrap(),
        text: "Answered waiting input".to_owned(),
        answers: vec![queued[0].clone()],
    }));
    let output = event(&mut backend).await;
    assert!(
        matches!(&output, BuiltinEvent::AssistantCompleted(reply) if reply.user_message_ids == [queued[0].clone()]),
        "{output:?}"
    );
    for id in &queued {
        agent.event(AgentEvent::Idle);
        agent.event(AgentEvent::InputsAnswered(vec![id.clone()]));
    }

    agent.event(AgentEvent::Idle);
    assert!(matches!(agent.call().await, Call::Close));
    let expected_ids = [command.message.id, queued[0].clone(), queued[1].clone()];
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
        if end.state == TurnEndState::Finished && end.user_message_ids == expected_ids)
    );
    host.shutdown().await;
}

#[tokio::test]
async fn note_receipts_cover_consumed_notes_once_and_unread_notes_can_recur() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let first_note = note("first");
    let unread_note = note("unread");
    let last_note = note("later");
    let mut command = turn("thread", "notes");
    command.notices = Some(vec![first_note.clone(), unread_note.clone()]);
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(command.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    assert_eq!(
        start.request.initial.notices,
        vec![first_note.clone(), unread_note.clone()]
    );
    let mut agent = start.connect();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));
    let notice = NoticeCommand {
        command_id: CommandId::new("deliver-note").unwrap(),
        thread_id: command.thread_id.clone(),
        turn_id: command.turn_id.clone(),
        notices: vec![first_note.clone(), last_note.clone()],
    };
    send_raw(&mut writer, BuiltinCommand::Notice(notice.clone())).await;
    send_raw(&mut writer, BuiltinCommand::Notice(notice)).await;
    assert!(
        matches!(agent.call().await, Call::Input(input, InputDisposition::Accepted) if input.message.is_none() && input.notices == vec![last_note.clone()])
    );
    for _ in 0..2 {
        agent.event(AgentEvent::InputConsumed {
            command_id: Some(CommandId::new("deliver-note").unwrap()),
            notices: vec![
                first_note.id.clone(),
                note("unsent").id,
                last_note.id.clone(),
            ],
        });
    }
    for expected in [&first_note, &last_note] {
        assert!(
            matches!(builtin(&*reader).await, BuiltinEvent::NoticeRead(event) if event.notice_ids == vec![expected.id.clone()])
        );
    }
    agent.event(AgentEvent::Idle);
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnCompleted(_)
    ));
    let mut next = turn("thread", "next-notes");
    next.notices = Some(vec![first_note, unread_note.clone(), last_note]);
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(next.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    assert_eq!(start.request.initial.notices, vec![unread_note.clone()]);
    let mut agent = start.connect();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));
    agent.note_on_close(unread_note.id.clone()).await;
    send_raw(
        &mut writer,
        BuiltinCommand::Stop(control("stop-with-read-note", &next)),
    )
    .await;
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::NoticeRead(event) if event.notice_ids == vec![unread_note.id])
    );
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::TurnCompleted(end) if end.state == TurnEndState::Stopped)
    );
    assert!(matches!(agent.call().await, Call::Close));
    send_raw(
        &mut writer,
        BuiltinCommand::StatsRead(CommandIdentity {
            command_id: CommandId::new("note-barrier").unwrap(),
        }),
    )
    .await;
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    host.shutdown().await;
}
