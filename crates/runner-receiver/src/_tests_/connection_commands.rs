//! Command preparation and transport ordering under controlled waits.

#[path = "connection_message_notes.rs"]
mod message_notes;
#[path = "connection_stop_slots.rs"]
mod stop_slots;

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;
use runner_protocol::codec::Message;
use runner_protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_protocol::files::reports::{RefreshReport, ReportRefresh};
use runner_protocol::handshake::{Capability, KnownCapability, PROTOCOL_VERSION};
use runner_protocol::ids::{CommandId, MessageId, RunnerId, StreamId, ThreadId, TurnId};
use runner_protocol::turns::{MessageCommand, TurnControl, UserMessage};
use runner_protocol::wire::Count;
use tokio::sync::Notify;
use unimock::{MockFn, Unimock, matching};

use crate::connection::Connection;
use crate::store::StoreMock;
use crate::{
    CommandPreparation, CommandSender, Error, IncomingEvent, MemoryStore, RunnerStore, StoreError,
    StoreOutcome, StreamPosition, ThreadCommand, WelcomeOptions,
};

use super::{MockTransport, WireMock, hello};

#[tokio::test]
async fn offered_ports_refresh_is_blocked_when_welcome_declines_ports() {
    let Message::Hello(mut hello) = hello(PROTOCOL_VERSION).decode().unwrap() else {
        panic!("expected hello");
    };
    hello
        .capabilities
        .push(Capability::Known(KnownCapability::Ports));
    let welcome = WelcomeOptions::default().welcome(&hello, Count::ZERO);
    let connection = Arc::new(Connection::new(
        Box::new(MockTransport::new(Arc::new(Unimock::new(())))),
        Arc::new(MemoryStore::default()),
        Arc::new(hello),
        Arc::new(welcome),
    ));
    let sender = CommandSender(Arc::downgrade(&connection));
    let command = Command::Builtin(BuiltinCommand::ReportRefresh(ReportRefresh {
        command_id: CommandId::new("ports").unwrap(),
        report: RefreshReport::Ports,
    }));
    assert_eq!(
        sender.send(command).await,
        Err(Error::CapabilityNotAccepted)
    );
}

#[tokio::test]
async fn stalled_command_only_holds_up_its_own_thread() {
    let mock = Arc::new(Unimock::new((
        StoreMock::prepare_command
            .next_call(matching!((_, _, target)
            if target.thread_id.as_str() == "first" && target.register_turn.is_none()))
            .returns(Ok(CommandPreparation::Ready {
                read_notice_ids: Default::default(),
            })),
        StoreMock::prepare_command
            .next_call(matching!((_, _, target)
            if target.thread_id.as_str() == "second" && target.register_turn.is_none()))
            .returns(Ok(CommandPreparation::Ready {
                read_notice_ids: Default::default(),
            })),
        WireMock::send
            .next_call(
                matching!((Message::Command(Command::Builtin(BuiltinCommand::Message(message))),)
            if message.command_id.as_str() == "other-thread"),
            )
            .returns(Ok(())),
        WireMock::send
            .next_call(
                matching!((Message::Command(Command::Builtin(BuiltinCommand::StatsRead(command))),)
            if command.command_id.as_str() == "stats"),
            )
            .returns(Ok(())),
        WireMock::send
            .next_call(
                matching!((Message::Command(Command::Builtin(BuiltinCommand::Message(message))),)
            if message.command_id.as_str() == "held"),
            )
            .returns(Ok(())),
        StoreMock::prepare_command
            .next_call(matching!((_, _, target)
            if target.thread_id.as_str() == "first" && target.register_turn.is_none()))
            .returns(Ok(CommandPreparation::Ready {
                read_notice_ids: Default::default(),
            })),
        WireMock::send
            .next_call(
                matching!((Message::Command(Command::Builtin(BuiltinCommand::Message(message))),)
            if message.command_id.as_str() == "same-thread"),
            )
            .returns(Ok(())),
    )));
    let store_release = Arc::new(Notify::new());
    let write_release = Arc::new(Notify::new());
    let connection = connected(mock, store_release.clone(), write_release.clone());
    let sender = CommandSender(Arc::downgrade(&connection));
    let mut stalled = pin!(sender.send(message("first", "held")));
    let mut same_thread = pin!(sender.send(message("first", "same-thread")));
    let mut other_thread = pin!(sender.send(message("second", "other-thread")));
    let mut no_thread = pin!(sender.send(Command::Builtin(BuiltinCommand::StatsRead(
        CommandIdentity {
            command_id: CommandId::new("stats").unwrap()
        },
    ))));
    let mut context = Context::from_waker(Waker::noop());

    assert!(stalled.as_mut().poll(&mut context).is_pending());
    assert!(same_thread.as_mut().poll(&mut context).is_pending());
    assert!(
        matches!(
            (
                other_thread.as_mut().poll(&mut context),
                no_thread.as_mut().poll(&mut context)
            ),
            (Poll::Ready(Ok(())), Poll::Ready(Ok(())))
        ),
        "another thread and a threadless command must progress while the first thread waits"
    );

    store_release.notify_one();
    assert!(
        stalled.as_mut().poll(&mut context).is_pending(),
        "the first write should still be held"
    );
    assert!(
        same_thread.as_mut().poll(&mut context).is_pending(),
        "the later message overtook the held write"
    );
    write_release.notify_one();
    stalled.await.unwrap();
    same_thread.await.unwrap();
}

#[tokio::test]
async fn stop_registers_and_sends_while_an_earlier_command_is_blocked() {
    let mock = Arc::new(Unimock::new((
        StoreMock::prepare_command.next_call(matching!((_, _, target)
            if target.thread_id.as_str() == "first" && target.register_turn.is_none())).returns(Ok(CommandPreparation::Ready { read_notice_ids: Default::default() })),
        StoreMock::prepare_command.next_call(matching!((_, _, target)
            if target.thread_id.as_str() == "first" && target.register_turn.as_ref().is_some_and(|turn| turn.as_str() == "turn"))).returns(Ok(CommandPreparation::Ready { read_notice_ids: Default::default() })),
        WireMock::send.next_call(matching!((Message::Command(Command::Builtin(BuiltinCommand::Stop(stop))),)
            if stop.command_id.as_str() == "stop-during-store")).returns(Ok(())),
        WireMock::send.next_call(matching!((Message::Command(Command::Builtin(BuiltinCommand::Message(message))),)
            if message.command_id.as_str() == "held")).returns(Ok(())),
        StoreMock::prepare_command.next_call(matching!((_, _, target)
            if target.thread_id.as_str() == "first" && target.register_turn.as_ref().is_some_and(|turn| turn.as_str() == "turn"))).returns(Ok(CommandPreparation::Ready { read_notice_ids: Default::default() })),
        WireMock::send.next_call(matching!((Message::Command(Command::Builtin(BuiltinCommand::Stop(stop))),)
            if stop.command_id.as_str() == "stop-during-write")).returns(Ok(())),
    )));
    let store_release = Arc::new(Notify::new());
    let write_release = Arc::new(Notify::new());
    let connection = connected(mock, store_release.clone(), write_release.clone());
    let sender = CommandSender(Arc::downgrade(&connection));
    let mut stalled = pin!(sender.send(message("first", "held")));
    let mut during_store = pin!(sender.send(stop("first", "stop-during-store")));
    let mut during_write = pin!(sender.send(stop("first", "stop-during-write")));
    let mut context = Context::from_waker(Waker::noop());

    assert!(stalled.as_mut().poll(&mut context).is_pending());
    assert!(
        matches!(
            during_store.as_mut().poll(&mut context),
            Poll::Ready(Ok(()))
        ),
        "Stop waited behind the earlier store call"
    );
    store_release.notify_one();
    assert!(stalled.as_mut().poll(&mut context).is_pending());
    assert!(
        matches!(
            during_write.as_mut().poll(&mut context),
            Poll::Ready(Ok(()))
        ),
        "Stop waited behind the earlier transport call"
    );
    write_release.notify_one();
    stalled.await.unwrap();

    tokio::task::unconstrained(async {
        stop_slots::pending_lookups_leave_space_for_a_registered_stop();
    })
    .await;
}

fn connected(
    mock: Arc<Unimock>,
    store_release: Arc<Notify>,
    write_release: Arc<Notify>,
) -> Arc<Connection> {
    let Message::Hello(hello) = hello(PROTOCOL_VERSION).decode().unwrap() else {
        panic!("expected hello");
    };
    let welcome = WelcomeOptions::default().welcome(&hello, Count::ZERO);
    Arc::new(Connection::new(
        Box::new(MockTransport {
            mock: mock.clone(),
            held_write: Some((CommandId::new("held").unwrap(), write_release)),
        }),
        Arc::new(GatedStore {
            mock,
            store_release,
            prepared: AtomicBool::new(false),
        }),
        Arc::new(hello),
        Arc::new(welcome),
    ))
}

fn message(thread: &str, id: &str) -> Command {
    Command::Builtin(BuiltinCommand::Message(MessageCommand {
        command_id: CommandId::new(id).unwrap(),
        thread_id: ThreadId::new(thread).unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
        message: UserMessage {
            id: MessageId::new(id).unwrap(),
            text: "A message".into(),
        },
        attachments: None,
        notices: None,
    }))
}

fn stop(thread: &str, id: &str) -> Command {
    Command::Builtin(BuiltinCommand::Stop(TurnControl {
        command_id: CommandId::new(id).unwrap(),
        thread_id: ThreadId::new(thread).unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
    }))
}

struct GatedStore {
    mock: Arc<Unimock>,
    store_release: Arc<Notify>,
    prepared: AtomicBool,
}

#[async_trait]
impl RunnerStore for GatedStore {
    async fn load_stream(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
    ) -> Result<StreamPosition, StoreError> {
        self.mock.load_stream(runner, stream).await
    }

    async fn prepare_command(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
        command: &ThreadCommand,
    ) -> Result<CommandPreparation, StoreError> {
        let hold = !self.prepared.swap(true, Ordering::Relaxed);
        let result = self.mock.prepare_command(runner, stream, command).await;
        if hold {
            self.store_release.notified().await;
        }
        result
    }

    async fn store_event(
        &self,
        runner: &RunnerId,
        event: IncomingEvent,
    ) -> Result<StoreOutcome, StoreError> {
        self.mock.store_event(runner, event).await
    }
}
