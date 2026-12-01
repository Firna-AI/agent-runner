//! Stop admission on a new connection with no ordinary credit.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::{BuiltinCommand, Command};
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::ids::{CommandId, RunnerId, StreamId};
use runner_receiver::protocol::stop::{MAX_STOP_REQUESTS, StopCancelResult};
use runner_receiver::protocol::turn_events::TurnContext;
use runner_receiver::protocol::turns::TurnControl;
use runner_receiver::protocol::wire::{Count, True};
use runner_receiver::{
    CommandPreparation, Error, IncomingEvent, MemoryStore, Received, RunnerStore, StoreError,
    StoreOutcome, StreamPosition, ThreadCommand, TurnStatus, async_trait,
};
use serde_json::json;
use tokio::sync::Notify;
use tokio::task::unconstrained;
use tokio::time::timeout;

use crate::support::{Peer, bounded, connected, delivery, envelope, hello};

use super::super::confirm_order::end;
use super::super::turns::{register, turn};
use super::start_turn;

#[tokio::test]
async fn a_saturated_stop_window_allows_a_turn_end_to_be_stored_and_confirmed() {
    let store = Arc::new(MemoryStore::default());
    let mut hello = hello();
    hello.stop_cancel = Some(True::default());
    let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
    let target = turn("thread", "pending");
    register(&receiver, &peer, &target).await;

    let sender = receiver.commands();
    let mut in_flight = Vec::new();
    let mut context = Context::from_waker(Waker::noop());
    for index in 0..MAX_STOP_REQUESTS {
        let command = stop(&target, &format!("in-flight-{index}"));
        let mut sending = Box::pin(unconstrained(sender.send(command)));
        assert_eq!(sending.as_mut().poll(&mut context), Poll::Pending);
        let Some(Message::StopCancel(request)) = peer.read().await else {
            panic!("expected a cancellation request");
        };
        in_flight.push((request.request, sending));
    }
    let mut late = pin!(unconstrained(sender.send(stop(&target, "while-full"))));
    assert_eq!(late.as_mut().poll(&mut context), Poll::Pending);

    peer.send(&envelope(&hello, 1, end(&target))).await;
    let received = timeout(Duration::from_secs(5), receiver.next()).await;
    assert!(
        matches!(received, Ok(Some(Ok(Received::Event(delivery))))
            if delivery.ended_turn.as_ref() == Some(&target)),
        "the receiver must deliver the turn end before any Stop result is released"
    );
    peer.confirm(&hello, 1).await;
    assert_eq!(
        store.turn_status(&hello.runner_id, &hello.stream_id, &target),
        Ok(Some(TurnStatus::Ended))
    );

    let (request, first) = in_flight.swap_remove(0);
    peer.send(&Message::StopCancelResult(StopCancelResult {
        request,
        known: true,
    }))
    .await;
    assert_eq!(bounded(first).await, Ok(()));
    assert_eq!(bounded(late).await, Err(Error::TurnEnded));
}

#[tokio::test]
async fn a_reconnect_uses_ordinary_credit_only_when_stop_needs_to_create_a_record() {
    let store = Arc::new(MemoryStore::default());
    let mut hello = hello();
    hello.stop_cancel = Some(True::default());
    hello.command_budget = Some(Count::new(2).unwrap());
    hello.notice_budget = Some(Count::new(2).unwrap());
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

#[derive(Default)]
struct PausedRegistration {
    store: MemoryStore,
    release: Notify,
}

#[async_trait]
impl RunnerStore for PausedRegistration {
    async fn load_stream(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
    ) -> Result<StreamPosition, StoreError> {
        self.store.load_stream(runner, stream).await
    }

    async fn prepare_command(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
        command: &ThreadCommand,
    ) -> Result<CommandPreparation, StoreError> {
        let result = self.store.prepare_command(runner, stream, command).await?;
        if !command.check_turn_only {
            self.release.notified().await;
        }
        Ok(result)
    }

    async fn store_event(
        &self,
        runner: &RunnerId,
        event: IncomingEvent,
    ) -> Result<StoreOutcome, StoreError> {
        self.store.store_event(runner, event).await
    }
}

#[tokio::test]
async fn a_stop_waiting_for_credit_rechecks_the_turn_after_it_is_sent() {
    let mut hello = hello();
    hello.stop_cancel = Some(True::default());
    hello.command_budget = Some(Count::new(1).unwrap());
    let store = Arc::new(PausedRegistration::default());
    let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
    let sender = receiver.commands();
    let target = turn("thread", "turn");
    let mut start = pin!(sender.send(start_turn()));
    assert_eq!(
        start.as_mut().poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    );
    let mut cancel = pin!(sender.send(stop(&target, "stop-after-register")));
    assert_eq!(
        cancel
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    );
    answer_cancel(&mut peer, &target, false).await;
    peer.send(&envelope(&hello, 1, BuiltinEvent::RunnerReady))
        .await;
    delivery(&mut receiver).await;
    peer.confirm(&hello, 1).await;
    assert_eq!(
        cancel
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    );

    store.release.notify_one();
    bounded(start).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(start_turn())));
    assert_eq!(
        cancel
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    );
    let response = pin!(peer.read()).poll(&mut Context::from_waker(Waker::noop()));
    let Poll::Ready(Some(Message::StopCancel(request))) = response else {
        panic!("the Stop did not retry when the Turn was sent: {response:?}");
    };
    assert_eq!(request.stop.thread_id, target.thread_id);
    assert_eq!(request.stop.turn_id, target.turn_id);
    assert_eq!(request.stop.command_id.as_str(), "stop-after-register");
    peer.send(&Message::StopCancelResult(StopCancelResult {
        request: request.request,
        known: true,
    }))
    .await;
    bounded(cancel).await.unwrap();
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
