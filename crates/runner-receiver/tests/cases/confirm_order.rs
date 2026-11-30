//! Turn end confirmations stay behind commands that passed admission.

use std::sync::Arc;

use async_trait::async_trait;
use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::{BuiltinCommand, Command};
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::ids::{CommandId, DiagnosticCode};
use runner_receiver::protocol::turn_events::{Diagnostic, TurnFailed};
use runner_receiver::protocol::turns::TurnControl;
use runner_receiver::protocol::wire::Count;
use runner_receiver::transport::{Frame, Transport, error};
use runner_receiver::{MemoryStore, Receiver, TurnStatus};
use tokio::sync::Notify;

use crate::support::{Accept, bounded, delivery, envelope, hello, pipe};

use super::turns::{register, turn};

#[derive(Default)]
struct StopGate {
    writing: Notify,
    release: Notify,
    received_event: Notify,
}

struct GatedStop {
    inner: Box<dyn Transport>,
    gate: Arc<StopGate>,
}

#[async_trait]
impl Transport for GatedStop {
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
            Message::Command(Command::Builtin(BuiltinCommand::Stop(_)))
        ) {
            self.gate.writing.notify_one();
            self.gate.release.notified().await;
        }
        self.inner.send(message).await
    }
}

#[tokio::test]
async fn an_end_confirmation_waits_for_an_already_prepared_stop() {
    let store = Arc::new(MemoryStore::default());
    let gate = Arc::new(StopGate::default());
    let (inner, mut peer) = pipe();
    let hello = hello();
    peer.send(&Message::Hello(hello.clone())).await;
    let transport = Box::new(GatedStop {
        inner,
        gate: gate.clone(),
    });
    let mut receiver = bounded(Receiver::accept(transport, None, store.clone(), &Accept))
        .await
        .unwrap();
    assert!(matches!(peer.read().await, Some(Message::Welcome(_))));
    let turn = turn("thread", "racing");
    register(&receiver, &peer, &turn).await;
    let stop = Command::Builtin(BuiltinCommand::Stop(TurnControl {
        command_id: CommandId::new("stop-racing").unwrap(),
        thread_id: turn.thread_id.clone(),
        turn_id: turn.turn_id.clone(),
    }));
    let commands = receiver.commands();
    let sent = stop.clone();
    let sending = tokio::spawn(async move { commands.send(sent).await });
    bounded(gate.writing.notified()).await;
    peer.send(&envelope(
        &hello,
        1,
        BuiltinEvent::TurnFailed(TurnFailed {
            turn: turn.clone(),
            duration_ms: Count::ZERO,
            error: Diagnostic {
                code: DiagnosticCode::new("agent_failed").unwrap(),
                message: "Agent failed.".to_owned(),
            },
            user_message_ids: Vec::new(),
        }),
    ))
    .await;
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
