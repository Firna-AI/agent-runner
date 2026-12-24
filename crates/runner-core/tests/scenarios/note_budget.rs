//! App note pressure and independent command admission.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use runner_core::protocol::turns::{MessageCommand, Notice, NoticeCommand, UserMessage};
use runner_core::protocol::wire::Count;
use runner_core::{AgentEvent, InputDisposition, MemoryDisk, Services};
use runner_receiver::MemoryStore;

use crate::support::{
    Call, Host, ScriptedDriver, bounded, builtin, event, read, ready, send, turn, welcome,
};

fn note(id: &str) -> Notice {
    Notice {
        id: NoticeId::new(id).unwrap(),
        text: format!("App note {id}"),
    }
}

#[tokio::test]
async fn held_notes_keep_their_allowance_when_a_reconnect_accepts_it() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let legacy = host.pipe();
    let Some(Message::Hello(hello)) = read(&*legacy).await else {
        panic!("expected hello");
    };
    let Message::Welcome(mut accepted) = welcome(&hello, 0) else {
        unreachable!();
    };
    accepted.command_budget = hello.command_budget;
    legacy.send(&Message::Welcome(accepted)).await.unwrap();
    for _ in 0..3 {
        builtin(&*legacy).await;
    }

    let first = turn("thread", "legacy-notes");
    legacy
        .send(&Message::Command(Command::Builtin(BuiltinCommand::Turn(
            Box::new(first.clone()),
        ))))
        .await
        .unwrap();
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    let mut granted = false;
    let mut started = false;
    for _ in 0..2 {
        match read(&*legacy).await {
            Some(Message::CommandBudget(grant)) => {
                assert_eq!(grant.commands().get(), 1);
                granted = true;
            }
            Some(Message::Event(event)) => {
                assert!(matches!(
                    event.event,
                    runner_core::protocol::events::Event::Builtin(BuiltinEvent::TurnStarted(_))
                ));
                started = true;
            }
            other => panic!("expected a grant or turn start: {other:?}"),
        }
    }
    assert!(granted && started);
    for index in 0..32 {
        let id = format!("legacy-note-{index}");
        let command = BuiltinCommand::Notice(NoticeCommand {
            command_id: CommandId::new(id.clone()).unwrap(),
            thread_id: first.thread_id.clone(),
            turn_id: first.turn_id.clone(),
            notices: vec![note(&id)],
        });
        legacy
            .send(&Message::Command(Command::Builtin(command)))
            .await
            .unwrap();
        assert!(matches!(
            agent.call().await,
            Call::Input(_, InputDisposition::Accepted)
        ));
    }
    drop(legacy);
    host.allow_reconnect();
    let modern = host.pipe();
    let Some(Message::Hello(hello)) = read(&*modern).await else {
        panic!("expected another hello");
    };
    assert_eq!(
        hello.notice_budget,
        Some(Count::ZERO),
        "held notes must still occupy their allowance"
    );
    let Message::Welcome(mut accepted) = welcome(&hello, 4) else {
        unreachable!();
    };
    accepted.command_budget = hello.command_budget;
    accepted.notice_budget = hello.notice_budget;
    modern.send(&Message::Welcome(accepted)).await.unwrap();
    loop {
        match read(&*modern).await {
            Some(Message::CommandBudget(grant)) => {
                assert_eq!(grant.commands().get(), 32);
                assert_eq!(grant.notices(), Some(Count::ZERO));
                break;
            }
            Some(Message::Event(_)) => {}
            other => panic!("expected an ordinary budget grant: {other:?}"),
        }
    }
    host.shutdown().await;
}

#[tokio::test]
async fn held_notes_leave_room_for_user_input_and_other_turns() {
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
    let first = turn("thread", "holds-notes");
    send(&backend, BuiltinCommand::Turn(Box::new(first.clone()))).await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));

    let notice = |index| {
        let id = format!("held-note-{index}");
        BuiltinCommand::Notice(NoticeCommand {
            command_id: CommandId::new(id.clone()).unwrap(),
            thread_id: first.thread_id.clone(),
            turn_id: first.turn_id.clone(),
            notices: vec![note(&id)],
        })
    };
    for index in 0..32 {
        send(&backend, notice(index)).await;
        assert!(
            matches!(agent.call().await, Call::Input(input, InputDisposition::Accepted)
            if input.notices == [note(&format!("held-note-{index}"))])
        );
    }
    let sender = backend.commands();
    let mut waiting_note = pin!(sender.send(Command::Builtin(notice(32))));
    assert!(
        waiting_note
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );

    let message = UserMessage {
        id: MessageId::new("releases-notes").unwrap(),
        text: "Next reply".to_owned(),
    };
    let input = Command::Builtin(BuiltinCommand::Message(MessageCommand {
        command_id: CommandId::new("next-input").unwrap(),
        thread_id: first.thread_id.clone(),
        turn_id: first.turn_id.clone(),
        message: message.clone(),
        attachments: None,
        notices: None,
    }));
    assert_eq!(
        pin!(sender.send(input)).poll(&mut Context::from_waker(Waker::noop())),
        Poll::Ready(Ok(())),
        "a waiting notice held the slot or send order for a user message"
    );
    assert!(
        matches!(agent.call().await, Call::Input(input, InputDisposition::Accepted)
        if input.message == Some(message))
    );
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("other", "new-turn"))),
    )
    .await;
    let next = bounded(starts.recv()).await.unwrap();
    assert_eq!(next.request.turn.turn_id.as_str(), "new-turn");
    let _other_agent = next.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));

    agent.event(AgentEvent::InputConsumed {
        command_id: Some(CommandId::new("held-note-0").unwrap()),
        notices: vec![note("held-note-0").id],
    });
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::NoticeRead(_)
    ));
    bounded(waiting_note).await.unwrap();
    assert!(
        matches!(agent.call().await, Call::Input(input, InputDisposition::Accepted)
        if input.notices == [note("held-note-32")])
    );
    host.shutdown().await;
}
