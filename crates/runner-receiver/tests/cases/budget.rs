//! Command senders and automatic repairs share the connection budget.

mod stop;
mod zero;

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Waker};

use runner_receiver::protocol::codec::{self, Message};
use runner_receiver::protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::ids::{CommandId, NoticeId, ThreadId, TurnId};
use runner_receiver::protocol::turn_events::{NoticeRead, TurnContext};
use runner_receiver::protocol::turns::{Notice, TurnControl};
use runner_receiver::protocol::wire::Count;
use runner_receiver::{Error, MemoryStore, StoredEvent};

use crate::support::{bounded, connected, delivery, envelope, hello};

use super::confirm_order::end;
use super::turns::{register, send_start, turn};

#[tokio::test]
async fn receiver_reports_an_empty_grant_as_an_invalid_command_budget() {
    assert_invalid_grant(br#"{"type":"command.budget","commands":0}"#).await;
}

#[tokio::test]
async fn receiver_reports_a_non_number_grant_as_an_invalid_command_budget() {
    assert_invalid_grant(br#"{"type":"command.budget","commands":"one"}"#).await;
}

async fn assert_invalid_grant(bytes: &[u8]) {
    let mut hello = hello();
    hello.command_budget = Some(Count::ZERO);
    let (mut receiver, mut peer) = connected(Arc::new(MemoryStore::default()), &hello).await;
    peer.send_bytes(bytes).await;
    assert_eq!(
        bounded(receiver.next()).await.and_then(Result::err),
        Some(Error::InvalidCommandBudget)
    );
}

#[tokio::test]
async fn a_complete_report_cancels_a_repair_waiting_for_budget() {
    let mut hello = hello();
    hello.command_budget = Some(Count::ZERO);
    let (mut receiver, mut peer) = connected(Arc::new(MemoryStore::default()), &hello).await;
    peer.send_event_json(
        &hello,
        1,
        r#"{"type":"files.changed","rootId":"repo","revision":2,"changes":[]}"#,
    )
    .await;
    delivery(&mut receiver).await;
    peer.confirm(&hello, 1).await;
    peer.send_event_json(
        &hello,
        2,
        r#"{"type":"files.snapshot","rootId":"repo","report":"tree","revision":3,"partNumber":1,"partCount":1,"entries":[],"omittedEntryCount":0}"#,
    ).await;
    delivery(&mut receiver).await;
    peer.confirm(&hello, 2).await;

    let stats = Command::Builtin(BuiltinCommand::StatsRead(CommandIdentity {
        command_id: CommandId::new("after-repair").unwrap(),
    }));
    peer.send_bytes(br#"{"type":"command.budget","commands":1}"#)
        .await;
    let sender = receiver.commands();
    let mut send = pin!(sender.send(stats.clone()));
    let command = tokio::select! {
        message = peer.read() => message,
        result = &mut send => {
            result.unwrap();
            peer.read().await
        }
    };
    assert_eq!(command, Some(Message::Command(stats)));
}

#[tokio::test]
async fn a_cancelled_turn_waiting_for_budget_is_never_registered() {
    let mut hello = hello();
    hello.command_budget = Some(Count::ZERO);
    let store = Arc::new(MemoryStore::default());
    let (receiver, _peer) = connected(store.clone(), &hello).await;
    let sender = receiver.commands();
    {
        let mut waiting = pin!(sender.send(start_turn()));
        assert!(
            waiting
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    let turn = TurnContext {
        thread_id: ThreadId::new("thread").unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
    };
    assert_eq!(
        store
            .turn_status(&hello.runner_id, &hello.stream_id, &turn)
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn an_ended_turn_returns_its_budget_slot_and_allows_confirmation_while_waiting() {
    let mut hello = hello();
    hello.command_budget = Some(Count::ZERO);
    let (mut receiver, mut peer) = connected(Arc::new(MemoryStore::default()), &hello).await;
    let sender = receiver.commands();
    let stop = Command::Builtin(BuiltinCommand::Stop(TurnControl {
        command_id: CommandId::new("stop").unwrap(),
        thread_id: ThreadId::new("thread").unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
    }));
    bounded(sender.send(stop.clone())).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(stop.clone())));

    let mut waiting = pin!(sender.send(start_turn()));
    assert!(
        waiting
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    peer.send_event_json(&hello, 1, r#"{"type":"turn.failed","threadId":"thread","turnId":"turn","durationMs":0,"error":{"code":"agent_failed","message":"Agent failed."},"userMessageIds":[]}"#).await;
    peer.confirm(&hello, 1).await;
    assert_eq!(
        delivery(&mut receiver).await.ended_turn,
        Some(TurnContext {
            thread_id: ThreadId::new("thread").unwrap(),
            turn_id: TurnId::new("turn").unwrap(),
        })
    );

    peer.send_bytes(br#"{"type":"command.budget","commands":1}"#)
        .await;
    assert_eq!(bounded(waiting).await, Err(Error::TurnEnded));
    let stats = Command::Builtin(BuiltinCommand::StatsRead(CommandIdentity {
        command_id: CommandId::new("after-refusal").unwrap(),
    }));
    bounded(sender.send(stats.clone())).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(stats)));
    assert_eq!(bounded(sender.send(stop)).await, Err(Error::TurnEnded));
}

#[tokio::test]
async fn a_turn_waiting_for_budget_omits_notes_confirmed_before_the_grant() {
    let mut hello = hello();
    hello.command_budget = Some(Count::new(1).unwrap());
    let (mut receiver, mut peer) = connected(Arc::new(MemoryStore::default()), &hello).await;
    let prior = turn("thread", "prior");
    register(&receiver, &peer, &prior).await;
    send_start(&mut receiver, &mut peer, &hello, 1, &prior).await;

    let Command::Builtin(BuiltinCommand::Turn(mut next)) = start_turn() else {
        panic!("expected a turn command");
    };
    let read = Notice {
        id: NoticeId::new("note-1").unwrap(),
        text: "Already read".to_owned(),
    };
    let unread = Notice {
        id: NoticeId::new("note-2").unwrap(),
        text: "Still unread".to_owned(),
    };
    next.notices = Some(vec![read.clone(), unread.clone()]);
    let sender = receiver.commands();
    let mut waiting = pin!(sender.send(Command::Builtin(BuiltinCommand::Turn(next.clone()))));
    assert!(
        waiting
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    let receipt = BuiltinEvent::NoticeRead(NoticeRead {
        turn: prior.clone(),
        notice_ids: vec![read.id],
    });
    peer.send(&envelope(&hello, 2, receipt.clone())).await;
    peer.confirm(&hello, 2).await;
    assert!(
        matches!(delivery(&mut receiver).await.event, StoredEvent::Builtin(event)
        if event.event == receipt)
    );
    peer.send(&envelope(&hello, 3, end(&prior))).await;
    peer.confirm(&hello, 3).await;
    assert_eq!(delivery(&mut receiver).await.ended_turn, Some(prior));

    peer.send_bytes(br#"{"type":"command.budget","commands":1}"#)
        .await;
    bounded(waiting).await.unwrap();
    next.notices = Some(vec![unread]);
    assert_eq!(
        peer.read().await,
        Some(Message::Command(Command::Builtin(BuiltinCommand::Turn(
            next
        ))))
    );
}

fn start_turn() -> Command {
    let bytes = br#"{"type":"turn","commandId":"start","threadId":"thread","turnId":"turn",
      "choice":{"agent":"codex","model":"test","effort":"low","fast":false},
      "message":{"id":"message","text":"test"},
      "credential":{"gatewayUrl":"https://example.invalid","token":"example","loginKind":"api-key"}}"#;
    let Message::Command(command) = codec::decode(bytes).unwrap() else {
        panic!("expected turn command");
    };
    command
}
