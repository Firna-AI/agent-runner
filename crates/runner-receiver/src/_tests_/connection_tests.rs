//! Handshake and receipt failure tests without I/O.

#[path = "connection_commands.rs"]
mod command_tests;

use std::sync::Arc;

use async_trait::async_trait;
use runner_protocol::codec::{self, Message};
use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::envelope::{EventEnvelope, EventHeader};
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::handshake::{Hello, PROTOCOL_VERSION, ProtocolVersion, Release};
use runner_protocol::ids::{CommandId, ProcessStartId, RunnerId, StreamId};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::{PositiveCount, Timestamp};
use runner_transport::{Frame, Transport, error};
use tokio::sync::Notify;
use unimock::{MockFn, Unimock, matching, unimock};

use crate::store::StoreMock;
use crate::{
    Acceptance, Error, Received, Receiver, RunnerState, StoreError, StreamPosition, WelcomeOptions,
};

#[unimock(api = WireMock)]
#[async_trait]
trait WireTransport {
    async fn receive(&self) -> Result<Option<Frame>, error::Error>;
    async fn send(&self, message: Message) -> Result<(), error::Error>;
}

struct MockTransport {
    mock: Arc<Unimock>,
    held_write: Option<(CommandId, Arc<Notify>)>,
}

impl MockTransport {
    fn new(mock: Arc<Unimock>) -> Self {
        Self {
            mock,
            held_write: None,
        }
    }
}

#[async_trait]
impl Transport for MockTransport {
    async fn receive(&self) -> Result<Option<Frame>, error::Error> {
        WireTransport::receive(&*self.mock).await
    }

    async fn send(&self, message: &Message) -> Result<(), error::Error> {
        let result = WireTransport::send(&*self.mock, message.clone()).await;
        if let Some((id, release)) = &self.held_write
            && let Message::Command(Command::Builtin(BuiltinCommand::Message(command))) = message
            && command.command_id == *id
        {
            release.notified().await;
        }
        result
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
        command_budget: None,
        notice_budget: None,
        stop_cancel: None,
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
        Box::new(MockTransport::new(mock.clone())),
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
        Box::new(MockTransport::new(mock.clone())),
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
