//! Confirmations stay behind commands that passed admission.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;
use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::handshake::Hello;
use runner_receiver::protocol::ids::{CommandId, DiagnosticCode, NoticeId};
use runner_receiver::protocol::turn_events::{Diagnostic, NoticeRead, TurnContext, TurnFailed};
use runner_receiver::protocol::turns::{Notice, NoticeCommand, TurnControl};
use runner_receiver::protocol::wire::Count;
use runner_receiver::transport::{Frame, Transport, error};
use runner_receiver::{MemoryStore, Receiver, TurnStatus};
use tokio::sync::Notify;

use crate::support::{Accept, Peer, bounded, connected, delivery, envelope, hello, pipe};

use super::turns::{register, turn};

#[derive(Default)]
struct CommandGate {
    held: AtomicBool,
    writing: Notify,
    release: Notify,
    received_event: Notify,
}

struct GatedCommand {
    inner: Box<dyn Transport>,
    gate: Arc<CommandGate>,
}

#[async_trait]
impl Transport for GatedCommand {
    async fn receive(&self) -> Result<Option<Frame>, error::Error> {
        let frame = self.inner.receive().await?;
        if matches!(
            frame.as_ref().map(Frame::decode),
            Some(Ok(Message::Event(_)))
        ) {
            self.gate.received_event.notify_one();
        }
        Ok(frame)
    }

    async fn send(&self, message: &Message) -> Result<(), error::Error> {
        if matches!(
            message,
            Message::Command(Command::Builtin(
                BuiltinCommand::Stop(_) | BuiltinCommand::Notice(_)
            ))
        ) && !self.gate.held.swap(true, Ordering::Relaxed)
        {
            self.gate.writing.notify_one();
            self.gate.release.notified().await;
        }
        self.inner.send(message).await
    }
}

#[tokio::test]
async fn an_end_confirmation_waits_for_an_already_prepared_stop() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut receiver, mut peer, gate) = gated(store.clone(), &hello).await;
    let turn = turn("thread", "racing");
    register(&receiver, &peer, &turn).await;
    let stop = stop(&turn);
    let commands = receiver.commands();
    let sent = stop.clone();
    let sending = tokio::spawn(async move { commands.send(sent).await });
    bounded(gate.writing.notified()).await;
    peer.send(&envelope(&hello, 1, end(&turn))).await;
    bounded(gate.received_event.notified()).await;
    gate.release.notify_one();

    assert_eq!(peer.read().await, Some(Message::Command(stop)));
    peer.confirm(&hello, 1).await;
    assert_eq!(delivery(&mut receiver).await.ended_turn, Some(turn.clone()));
    assert_eq!(bounded(sending).await.unwrap(), Ok(()));
    assert_eq!(
        store
            .turn_status(&hello.runner_id, &hello.stream_id, &turn)
            .unwrap(),
        Some(TurnStatus::Ended)
    );
}

#[tokio::test]
async fn a_cumulative_duplicate_confirmation_waits_for_a_prepared_stop() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut original, mut first) = connected(store.clone(), &hello).await;
    let turn = turn("thread", "racing");
    register(&original, &first, &turn).await;
    let (receiver, mut peer, gate) = gated(store, &hello).await;
    assert_eq!(receiver.welcome().confirmed_through, Count::ZERO);
    let stop = stop(&turn);
    let commands = receiver.commands();
    let sent = stop.clone();
    let sending = tokio::spawn(async move { commands.send(sent).await });
    bounded(gate.writing.notified()).await;

    let ready = envelope(&hello, 1, BuiltinEvent::RunnerReady);
    first.send(&ready).await;
    first.confirm(&hello, 1).await;
    delivery(&mut original).await;
    first.send(&envelope(&hello, 2, end(&turn))).await;
    first.confirm(&hello, 2).await;
    assert_eq!(delivery(&mut original).await.ended_turn, Some(turn));
    peer.send(&ready).await;
    bounded(gate.received_event.notified()).await;
    assert_stop_sends(
        &receiver,
        &peer,
        &super::turns::turn("other-thread", "active"),
    )
    .await;
    gate.release.notify_one();

    assert_eq!(peer.read().await, Some(Message::Command(stop)));
    peer.confirm(&hello, 2).await;
    assert_eq!(bounded(sending).await.unwrap(), Ok(()));
}

#[tokio::test]
async fn stop_bypasses_a_notice_waiting_to_be_confirmed() {
    let hello = hello();
    let (mut receiver, mut peer, gate) = gated(Arc::new(MemoryStore::default()), &hello).await;
    let turn = turn("thread", "notes");
    register(&receiver, &peer, &turn).await;
    let id = NoticeId::new("retry").unwrap();
    let notice = notice(&turn, &id);
    let commands = receiver.commands();
    let sent = notice.clone();
    let sending = tokio::spawn(async move { commands.send(sent).await });
    bounded(gate.writing.notified()).await;
    peer.send(&envelope(
        &hello,
        1,
        BuiltinEvent::NoticeRead(NoticeRead {
            turn: turn.clone(),
            notice_ids: vec![id],
        }),
    ))
    .await;
    bounded(gate.received_event.notified()).await;
    assert_stop_sends(&receiver, &peer, &turn).await;
    gate.release.notify_one();
    assert_eq!(peer.read().await, Some(Message::Command(notice)));
    peer.confirm(&hello, 1).await;
    assert_eq!(delivery(&mut receiver).await.ended_turn, None);
    assert_eq!(bounded(sending).await.unwrap(), Ok(()));
}

#[tokio::test]
async fn a_note_confirmation_waits_for_an_already_prepared_notice() {
    let hello = hello();
    let (mut receiver, mut peer, gate) = gated(Arc::new(MemoryStore::default()), &hello).await;
    let turn = turn("thread", "notes");
    register(&receiver, &peer, &turn).await;
    let id = NoticeId::new("retry").unwrap();
    let notice = notice(&turn, &id);
    let commands = receiver.commands();
    let sent = notice.clone();
    let sending = tokio::spawn(async move { commands.send(sent).await });
    bounded(gate.writing.notified()).await;
    peer.send(&envelope(
        &hello,
        1,
        BuiltinEvent::NoticeRead(NoticeRead {
            turn,
            notice_ids: vec![id],
        }),
    ))
    .await;
    bounded(gate.received_event.notified()).await;
    gate.release.notify_one();

    assert_eq!(peer.read().await, Some(Message::Command(notice)));
    peer.confirm(&hello, 1).await;
    assert_eq!(delivery(&mut receiver).await.ended_turn, None);
    assert_eq!(bounded(sending).await.unwrap(), Ok(()));
}

#[tokio::test]
async fn a_notice_with_only_confirmed_notes_sends_nothing_and_preserves_the_slot() {
    let mut hello = hello();
    hello.command_budget = Some(Count::new(1).unwrap());
    let (mut receiver, mut peer) = connected(Arc::new(MemoryStore::default()), &hello).await;
    let turn = turn("thread", "notes");
    register(&receiver, &peer, &turn).await;
    let id = NoticeId::new("read").unwrap();
    peer.send(&envelope(
        &hello,
        1,
        BuiltinEvent::NoticeRead(NoticeRead {
            turn: turn.clone(),
            notice_ids: vec![id.clone()],
        }),
    ))
    .await;
    peer.confirm(&hello, 1).await;
    delivery(&mut receiver).await;

    let sender = receiver.commands();
    peer.send_bytes(br#"{"type":"command.budget","commands":1}"#)
        .await;
    bounded(sender.send(notice(&turn, &id))).await.unwrap();
    {
        let mut frame = pin!(peer.read());
        assert_eq!(
            frame.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        );
    }
    let stats = Command::Builtin(BuiltinCommand::StatsRead(CommandIdentity {
        command_id: CommandId::new("after-notice").unwrap(),
    }));
    bounded(sender.send(stats.clone())).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(stats)));
}

fn notice(turn: &TurnContext, id: &NoticeId) -> Command {
    Command::Builtin(BuiltinCommand::Notice(NoticeCommand {
        command_id: CommandId::new("send-note").unwrap(),
        thread_id: turn.thread_id.clone(),
        turn_id: turn.turn_id.clone(),
        notices: vec![Notice {
            id: id.clone(),
            text: "Pending note".to_owned(),
        }],
    }))
}

async fn assert_stop_sends(receiver: &Receiver, peer: &Peer, turn: &TurnContext) {
    let stop = stop(turn);
    let commands = receiver.commands();
    let mut sending = pin!(commands.send(stop.clone()));
    assert_eq!(
        sending
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Ready(Ok(()))
    );
    assert_eq!(peer.read().await, Some(Message::Command(stop)));
}

async fn gated(store: Arc<MemoryStore>, hello: &Hello) -> (Receiver, Peer, Arc<CommandGate>) {
    let gate = Arc::new(CommandGate::default());
    let (inner, mut peer) = pipe();
    peer.send(&Message::Hello(hello.clone())).await;
    let transport = Box::new(GatedCommand {
        inner,
        gate: gate.clone(),
    });
    let receiver = bounded(Receiver::accept(transport, None, store, &Accept))
        .await
        .unwrap();
    assert!(matches!(peer.read().await, Some(Message::Welcome(_))));
    (receiver, peer, gate)
}

fn stop(turn: &TurnContext) -> Command {
    Command::Builtin(BuiltinCommand::Stop(TurnControl {
        command_id: CommandId::new(format!("stop-{}", turn.turn_id.as_str())).unwrap(),
        thread_id: turn.thread_id.clone(),
        turn_id: turn.turn_id.clone(),
    }))
}

pub(super) fn end(turn: &TurnContext) -> BuiltinEvent {
    BuiltinEvent::TurnFailed(TurnFailed {
        turn: turn.clone(),
        duration_ms: Count::ZERO,
        error: Diagnostic {
            code: DiagnosticCode::new("agent_failed").unwrap(),
            message: "Agent failed.".to_owned(),
        },
        user_message_ids: Vec::new(),
    })
}
