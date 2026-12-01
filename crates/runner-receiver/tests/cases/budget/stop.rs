//! Stop admission on a new connection with no ordinary credit.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Waker};

use runner_receiver::MemoryStore;
use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::{BuiltinCommand, Command};
use runner_receiver::protocol::ids::CommandId;
use runner_receiver::protocol::turn_events::TurnContext;
use runner_receiver::protocol::turns::TurnControl;
use runner_receiver::protocol::wire::Count;
use serde_json::json;

use crate::support::{Peer, bounded, connected, hello};

use super::super::turns::{register, turn};

#[tokio::test]
async fn a_reconnect_uses_ordinary_credit_only_when_stop_needs_to_create_a_record() {
    let store = Arc::new(MemoryStore::default());
    let mut hello = hello();
    hello
        .capabilities
        .push(serde_json::from_value(json!("stopCancel")).unwrap());
    hello.command_budget = Some(Count::new(2).unwrap());
    let pending = turn("pending-thread", "pending-turn");
    let lost = turn("lost-thread", "lost-turn");
    {
        let (receiver, peer) = connected(store.clone(), &hello).await;
        register(&receiver, &peer, &pending).await;
        register(&receiver, &peer, &lost).await;
    }
    hello.command_budget = Some(Count::ZERO);
    let (receiver, mut peer) = connected(store.clone(), &hello).await;
    let sender = receiver.commands();
    let unknown = turn("unknown-thread", "unknown-turn");
    let new_stop = stop(&unknown, "unknown-stop");
    let mut waiting = pin!(sender.send(new_stop.clone()));
    assert!(
        waiting
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    assert_eq!(
        store
            .turn_status(&hello.runner_id, &hello.stream_id, &unknown)
            .unwrap(),
        None
    );

    for command_id in ["cancel-pending", "cancel-pending-again"] {
        let mut sending = pin!(sender.send(stop(&pending, command_id)));
        assert!(
            sending
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        answer_cancel(&mut peer, &pending, true).await;
        bounded(sending).await.unwrap();
    }

    let lost_stop = stop(&lost, "stop-after-lost-turn");
    let mut sending = pin!(sender.send(lost_stop.clone()));
    assert!(
        sending
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    answer_cancel(&mut peer, &lost, false).await;
    assert!(
        sending
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    for (send, command) in [(sending, lost_stop), (waiting, new_stop)] {
        peer.send_bytes(br#"{"type":"command.budget","commands":1}"#)
            .await;
        bounded(send).await.unwrap();
        assert_eq!(peer.read().await, Some(Message::Command(command)));
    }
}

pub(super) async fn answer_cancel(peer: &mut Peer, turn: &TurnContext, known: bool) {
    let request = serde_json::to_value(peer.read().await.unwrap()).unwrap();
    assert_eq!(request["type"], "stop.cancel");
    assert_eq!(request["threadId"], turn.thread_id.as_str());
    assert_eq!(request["turnId"], turn.turn_id.as_str());
    assert!(request["request"].as_u64().unwrap() > 0);
    let result = json!({"type":"stop.cancel.result", "request":request["request"], "known":known});
    peer.send_bytes(&serde_json::to_vec(&result).unwrap()).await;
}

fn stop(turn: &TurnContext, command_id: &str) -> Command {
    Command::Builtin(BuiltinCommand::Stop(TurnControl {
        command_id: CommandId::new(command_id).unwrap(),
        thread_id: turn.thread_id.clone(),
        turn_id: turn.turn_id.clone(),
    }))
}
