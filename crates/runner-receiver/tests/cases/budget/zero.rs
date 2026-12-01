//! Priority replies and report repairs at zero ordinary and note budget.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use runner_receiver::protocol::backend_tools::ToolResult;
use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::ids::{
    CallId, CommandId, NoticeId, RequestId, SecretName, ThreadId, TurnId,
};
use runner_receiver::protocol::secrets::{SecretDeny, SecretGrant};
use runner_receiver::protocol::sensitive::SensitiveString;
use runner_receiver::protocol::turns::{Notice, NoticeCommand, TurnControl};
use runner_receiver::protocol::wire::True;
use runner_receiver::{MemoryStore, Receiver};

use crate::support::{Accept, bounded, delivery, envelope, hello, pipe};

use super::super::turns::{register, turn};
use super::stop::answer_cancel;

#[tokio::test]
async fn a_zero_budget_delays_commands_and_repairs_but_stop_still_sends() {
    let mut hello = hello();
    hello.stop_cancel = Some(True::default());
    let (transport, mut peer) = pipe();
    let mut offer = serde_json::to_value(Message::Hello(hello.clone())).unwrap();
    offer["commandBudget"] = 1.into();
    offer["noticeBudget"] = 1.into();
    peer.send_bytes(&serde_json::to_vec(&offer).unwrap()).await;
    let mut receiver = Receiver::accept(transport, None, Arc::new(MemoryStore::default()), &Accept)
        .await
        .unwrap();
    assert!(matches!(peer.read().await, Some(Message::Welcome(welcome))
        if welcome.command_budget.map(|count| count.get()) == Some(1)));

    assert_eq!(
        serde_json::to_value(receiver.welcome()).unwrap()["noticeBudget"],
        1
    );
    let pending = turn("thread", "turn");
    register(&receiver, &peer, &pending).await;
    let sender = receiver.commands();
    let app_note = |id| {
        Command::Builtin(BuiltinCommand::Notice(NoticeCommand {
            command_id: CommandId::new(id).unwrap(),
            thread_id: pending.thread_id.clone(),
            turn_id: pending.turn_id.clone(),
            notices: vec![Notice {
                id: NoticeId::new(id).unwrap(),
                text: "App note".to_owned(),
            }],
        }))
    };
    let first = app_note("first-note");
    bounded(sender.send(first.clone())).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(first)));

    let notice = app_note("next-note");
    let mut awaiting_notice = pin!(sender.send(notice.clone()));
    assert!(
        awaiting_notice
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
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
    let mut cancelling = pin!(sender.send(stop));
    assert!(
        cancelling
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    answer_cancel(&mut peer, &pending, true).await;
    bounded(cancelling).await.unwrap();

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

    peer.send_bytes(br#"{"type":"command.budget","commands":0,"notices":1}"#)
        .await;
    peer.send(&envelope(&hello, 3, BuiltinEvent::RunnerReady))
        .await;
    delivery(&mut receiver).await;
    peer.confirm(&hello, 3).await;

    let later = app_note("later-note");
    let mut awaiting_later = pin!(sender.send(later.clone()));
    assert_eq!(
        awaiting_later
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending,
        "the later note overtook the note already waiting for credit"
    );
    bounded(awaiting_notice).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(notice)));

    peer.send_bytes(br#"{"type":"command.budget","commands":0,"notices":1}"#)
        .await;
    bounded(awaiting_later).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(later)));

    peer.send_bytes(br#"{"type":"command.budget","commands":1}"#)
        .await;
    peer.repair().await;
    peer.send_bytes(br#"{"type":"command.budget","commands":1}"#)
        .await;
    bounded(send).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(stats)));
}
