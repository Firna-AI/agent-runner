//! Handshake and receipt failure tests without I/O.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use async_trait::async_trait;
use runner_protocol::codec::{self, Message};
use runner_protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_protocol::envelope::{EventEnvelope, EventHeader};
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::handshake::{Hello, PROTOCOL_VERSION, ProtocolVersion, Release};
use runner_protocol::ids::{CommandId, ProcessStartId, RunnerId, StreamId, ThreadId, TurnId};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::TurnControl;
use runner_protocol::wire::{Count, PositiveCount, Timestamp};
use runner_transport::{Frame, Transport, error};
use tokio::sync::Notify;
use unimock::{MockFn, Unimock, matching, unimock};

use crate::connection::Connection;
use crate::store::{StoreMock, ThreadCommand};
use crate::{
    Acceptance, CommandSender, Error, IncomingEvent, Received, Receiver, RunnerState, RunnerStore,
    StoreError, StoreOutcome, StreamPosition, WelcomeOptions,
};

#[unimock(api = WireMock)]
#[async_trait]
trait WireTransport {
    async fn receive(&self) -> Result<Option<Frame>, error::Error>;
    async fn send(&self, message: Message) -> Result<(), error::Error>;
}

struct MockTransport(Arc<Unimock>);

#[async_trait]
impl Transport for MockTransport {
    async fn receive(&self) -> Result<Option<Frame>, error::Error> {
        WireTransport::receive(&*self.0).await
    }

    async fn send(&self, message: &Message) -> Result<(), error::Error> {
        WireTransport::send(&*self.0, message.clone()).await
    }
}

struct VerifyBearer;

#[async_trait]
impl Acceptance for VerifyBearer {
    async fn accept(
        &self,
        hello: &Hello,
        bearer: Option<&SensitiveString>,
    ) -> Option<WelcomeOptions> {
        assert_eq!(hello.runner_id.as_str(), "runner-1");
        assert_eq!(hello.release.version, "1.0.0");
        assert_eq!(bearer.map(SensitiveString::expose), Some("test-bearer"));
        Some(WelcomeOptions::default())
    }
}

struct UnexpectedPolicy;

#[async_trait]
impl Acceptance for UnexpectedPolicy {
    async fn accept(&self, _: &Hello, _: Option<&SensitiveString>) -> Option<WelcomeOptions> {
        panic!("unsupported version reached the acceptance policy");
    }
}

fn hello(protocol_version: ProtocolVersion) -> Frame {
    frame(&Message::Hello(Hello {
        protocol_version,
        runner_id: RunnerId::new("runner-1").unwrap(),
        stream_id: StreamId::new("stream-1").unwrap(),
        process_start_id: ProcessStartId::new("process-1").unwrap(),
        release: Release {
            version: "1.0.0".to_owned(),
            target: "test-target".to_owned(),
            features: Vec::new(),
        },
        agents: Vec::new(),
        roots: Vec::new(),
        capabilities: Vec::new(),
        extensions: Vec::new(),
    }))
}

fn ready() -> Frame {
    frame(&Message::Event(EventEnvelope {
        header: EventHeader {
            stream_id: StreamId::new("stream-1").unwrap(),
            event_number: PositiveCount::ONE,
            occurred_at: Timestamp::from_millis(0).unwrap(),
        },
        event: Event::Builtin(BuiltinEvent::RunnerReady),
    }))
}

fn frame(message: &Message) -> Frame {
    Frame::new(codec::encode(message).unwrap()).unwrap()
}

async fn accept(mock: Arc<Unimock>) -> Receiver {
    Receiver::accept(
        Box::new(MockTransport(mock.clone())),
        Some(SensitiveString::new("test-bearer")),
        mock,
        &VerifyBearer,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn rejects_unsupported_version_before_contacting_policy_or_store() {
    let mock = Arc::new(Unimock::new(
        WireMock::receive
            .some_call(matching!())
            .returns(Ok(Some(hello(ProtocolVersion::new(
                PositiveCount::new(2).unwrap(),
            ))))),
    ));

    let result = Receiver::accept(
        Box::new(MockTransport(mock.clone())),
        None,
        mock,
        &UnexpectedPolicy,
    )
    .await;

    assert!(matches!(
        result,
        Err(Error::UnsupportedVersion { offered: 2 })
    ));
}

#[tokio::test]
async fn storage_failure_ends_the_connection_without_confirming_or_publishing() {
    let mock = Arc::new(Unimock::new((
        WireMock::receive
            .next_call(matching!())
            .returns(Ok(Some(hello(PROTOCOL_VERSION)))),
        StoreMock::load_stream
            .next_call(matching!(_, _))
            .returns(Ok(StreamPosition::default())),
        WireMock::send
            .next_call(matching!(Message::Welcome(_)))
            .returns(Ok(())),
        WireMock::receive
            .next_call(matching!())
            .returns(Ok(Some(ready()))),
        StoreMock::store_event
            .next_call(matching!((_, event) if event.event_number() == PositiveCount::ONE))
            .returns(Err(StoreError)),
    )));
    let mut receiver = accept(mock.clone()).await;

    assert!(matches!(
        receiver.next().await,
        Some(Err(Error::Store(StoreError)))
    ));
    assert!(receiver.next().await.is_none());
}

#[tokio::test]
async fn failed_confirm_preserves_the_committed_delivery() {
    let mock = Arc::new(Unimock::new((
        WireMock::receive
            .next_call(matching!())
            .returns(Ok(Some(hello(PROTOCOL_VERSION)))),
        StoreMock::load_stream
            .next_call(matching!(_, _))
            .returns(Ok(StreamPosition::default())),
        WireMock::send
            .next_call(matching!(Message::Welcome(_)))
            .returns(Ok(())),
        WireMock::receive
            .next_call(matching!())
            .returns(Ok(Some(ready()))),
        StoreMock::store_event
            .next_call(matching!(_, _))
            .answers(&|_, _, event| RunnerState::default().apply(event)),
        WireMock::send
            .next_call(matching!(Message::Confirm(_)))
            .returns(Err(error::Error::WriteUnusable)),
    )));
    let mut receiver = accept(mock.clone()).await;

    assert!(matches!(
        receiver.next().await,
        Some(Ok(Received::Event(_)))
    ));
    assert!(matches!(
        receiver.next().await,
        Some(Err(Error::Transport(error::Error::WriteUnusable)))
    ));
}

#[tokio::test]
async fn stalled_command_only_holds_up_its_own_thread() {
    let store = Arc::new(PausedStore(Notify::new()));
    let wire = Arc::new(Unimock::new(
        WireMock::send
            .each_call(matching!(Message::Command(_)))
            .answers(&|_, _| Ok(())),
    ));
    let Message::Hello(hello) = hello(PROTOCOL_VERSION).decode().unwrap() else {
        panic!("expected hello");
    };
    let welcome = WelcomeOptions::default().welcome(&hello, Count::ZERO);
    let connection = Arc::new(Connection::new(
        Box::new(MockTransport(wire)),
        store.clone(),
        Arc::new(hello),
        Arc::new(welcome),
    ));
    let sender = CommandSender(Arc::downgrade(&connection));
    let mut stalled = pin!(sender.send(stop("first", "paused")));
    let mut same_thread = pin!(sender.send(stop("first", "next")));
    let mut other_thread = pin!(sender.send(stop("second", "next")));
    let mut no_thread = pin!(sender.send(Command::Builtin(BuiltinCommand::StatsRead(
        CommandIdentity {
            command_id: CommandId::new("stats").unwrap(),
        }
    ))));
    let mut context = Context::from_waker(Waker::noop());

    assert!(stalled.as_mut().poll(&mut context).is_pending());
    assert!(same_thread.as_mut().poll(&mut context).is_pending());
    let other = other_thread.as_mut().poll(&mut context);
    let global = no_thread.as_mut().poll(&mut context);
    assert!(
        matches!((other, global), (Poll::Ready(Ok(())), Poll::Ready(Ok(())))),
        "another thread and a threadless command must progress while the first thread waits"
    );

    store.0.notify_one();
    stalled.await.unwrap();
    same_thread.await.unwrap();
}

fn stop(thread: &str, turn: &str) -> Command {
    Command::Builtin(BuiltinCommand::Stop(TurnControl {
        command_id: CommandId::new(format!("{thread}-{turn}")).unwrap(),
        thread_id: ThreadId::new(thread).unwrap(),
        turn_id: TurnId::new(turn).unwrap(),
    }))
}

struct PausedStore(Notify);

#[async_trait]
impl RunnerStore for PausedStore {
    async fn load_stream(&self, _: &RunnerId, _: &StreamId) -> Result<StreamPosition, StoreError> {
        unreachable!("the connection is already open");
    }

    async fn prepare_command(
        &self,
        _: &RunnerId,
        _: &StreamId,
        command: &ThreadCommand,
    ) -> Result<bool, StoreError> {
        if command.register_turn.as_ref().map(TurnId::as_str) == Some("paused") {
            self.0.notified().await;
        }
        Ok(true)
    }

    async fn store_event(
        &self,
        _: &RunnerId,
        _: IncomingEvent,
    ) -> Result<StoreOutcome, StoreError> {
        unreachable!("the test sends commands only");
    }
}
