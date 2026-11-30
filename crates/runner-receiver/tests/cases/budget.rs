//! Command senders and automatic repairs share the connection budget.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use runner_receiver::protocol::backend_tools::ToolResult;
use runner_receiver::protocol::codec::{self, Message};
use runner_receiver::protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::ids::{
    CallId, CommandId, NoticeId, RequestId, SecretName, ThreadId, TurnId,
};
use runner_receiver::protocol::secrets::{SecretDeny, SecretGrant};
use runner_receiver::protocol::sensitive::SensitiveString;
use runner_receiver::protocol::turn_events::{NoticeRead, TurnContext};
use runner_receiver::protocol::turns::{Notice, TurnControl};
use runner_receiver::protocol::wire::Count;
use runner_receiver::{Error, MemoryStore, Receiver, StoredEvent};

use crate::support::{Accept, bounded, connected, delivery, envelope, hello, pipe};

use super::confirm_order::end;
use super::turns::{register, send_start, turn};

#[tokio::test]
async fn a_zero_budget_delays_commands_and_repairs_but_stop_still_sends() {
    let hello = hello();
    let (transport, mut peer) = pipe();
    let mut offer = serde_json::to_value(Message::Hello(hello.clone())).unwrap();
    offer["commandBudget"] = 0.into();
    peer.send_bytes(&serde_json::to_vec(&offer).unwrap()).await;
    let mut receiver = Receiver::accept(transport, None, Arc::new(MemoryStore::default()), &Accept)
        .await
        .unwrap();
    assert!(matches!(peer.read().await, Some(Message::Welcome(welcome))
        if welcome.command_budget.map(|count| count.get()) == Some(0)));

    let sender = receiver.commands();
    let stats = Command::Builtin(BuiltinCommand::StatsRead(CommandIdentity {
        command_id: CommandId::new("stats").unwrap(),
    }));
    let mut send = pin!(sender.send(stats.clone()));
    assert!(
        send.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );

    let stop = Command::Builtin(BuiltinCommand::Stop(TurnControl {
        command_id: CommandId::new("stop").unwrap(),
        thread_id: ThreadId::new("thread").unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
    }));
    bounded(sender.send(stop.clone())).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(stop)));

    peer.send_event_json(
        &hello,
        1,
        r#"{"type":"files.changed","rootId":"repo","revision":2,"changes":[]}"#,
    )
    .await;
    delivery(&mut receiver).await;
    peer.confirm(&hello, 1).await;
    peer.send(&envelope(&hello, 2, BuiltinEvent::RunnerReady))
        .await;
    delivery(&mut receiver).await;
    peer.confirm(&hello, 2).await;

    for reply in [
        BuiltinCommand::ToolResult(ToolResult {
            command_id: CommandId::new("tool-result").unwrap(),
            call_id: CallId::new("call").unwrap(),
            text: "Result".to_owned(),
            is_error: None,
        }),
        BuiltinCommand::SecretGrant(SecretGrant {
            command_id: CommandId::new("secret-grant").unwrap(),
            request_id: RequestId::new("approved").unwrap(),
            values: BTreeMap::from([(
                SecretName::new("TOKEN").unwrap(),
                SensitiveString::new("sample"),
            )]),
        }),
        BuiltinCommand::SecretDeny(SecretDeny {
            command_id: CommandId::new("secret-deny").unwrap(),
            request_id: RequestId::new("denied").unwrap(),
            message: None,
        }),
    ] {
        let reply = Command::Builtin(reply);
        let mut sending = pin!(sender.send(reply.clone()));
        assert_eq!(
            sending
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop())),
            Poll::Ready(Ok(())),
            "{reply:?} must send with zero budget"
        );
        assert_eq!(peer.read().await, Some(Message::Command(reply)));
    }

    peer.send_bytes(br#"{"type":"command.budget","commands":1}"#)
        .await;
    peer.repair().await;
    peer.send_bytes(br#"{"type":"command.budget","commands":1}"#)
        .await;
    bounded(send).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(stats)));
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
