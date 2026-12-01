//! Test peers that can send typed messages or faulty JSON over real pipes.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use runner_receiver::protocol::codec::{self, Message};
use runner_receiver::protocol::commands::{BuiltinCommand, Command};
use runner_receiver::protocol::envelope::{EventEnvelope, EventHeader};
use runner_receiver::protocol::events::{BuiltinEvent, Event};
use runner_receiver::protocol::files::reports::ReportRefresh;
use runner_receiver::protocol::handshake::{Hello, PROTOCOL_VERSION, Release};
use runner_receiver::protocol::ids::{ProcessStartId, RootId, RunnerId, StreamId};
use runner_receiver::protocol::refusals::{RefusalMarker, RefusalReason};
use runner_receiver::protocol::sensitive::SensitiveString;
use runner_receiver::protocol::wire::{PositiveCount, Timestamp};
use runner_receiver::transport::{Transport, stdio};
use runner_receiver::{
    Acceptance, EventDelivery, Received, Receiver, RunnerStore, StoredEvent, WelcomeOptions,
};
use tokio::io::{AsyncWriteExt, DuplexStream, WriteHalf, duplex, sink, split};
use tokio::time::timeout;

pub(crate) struct Peer {
    input: Box<dyn Transport>,
    output: WriteHalf<DuplexStream>,
}

pub(crate) struct Accept;

#[async_trait]
impl Acceptance for Accept {
    async fn accept(
        &self,
        hello: &Hello,
        bearer: Option<&SensitiveString>,
    ) -> Option<WelcomeOptions> {
        assert!(bearer.is_none());
        Some(WelcomeOptions {
            capabilities: hello.capabilities.clone(),
            extensions: hello.extensions.clone(),
            tools: Vec::new(),
        })
    }
}

pub(crate) fn pipe() -> (Box<dyn Transport>, Peer) {
    let (backend, runner) = duplex(32_768);
    let (input, output) = split(backend);
    let (runner_in, runner_out) = split(runner);
    (
        stdio::attach(input, output),
        Peer {
            input: stdio::attach(runner_in, sink()),
            output: runner_out,
        },
    )
}

pub(crate) async fn connected(store: Arc<dyn RunnerStore>, hello: &Hello) -> (Receiver, Peer) {
    let (transport, mut peer) = pipe();
    peer.send(&Message::Hello(hello.clone())).await;
    let receiver = bounded(Receiver::accept(transport, None, store, &Accept))
        .await
        .unwrap();
    assert_eq!(
        peer.read().await,
        Some(Message::Welcome(receiver.welcome().clone()))
    );
    (receiver, peer)
}

pub(crate) fn hello() -> Hello {
    Hello {
        protocol_version: PROTOCOL_VERSION,
        runner_id: RunnerId::new("runner-1").unwrap(),
        stream_id: StreamId::new("stream-1").unwrap(),
        process_start_id: ProcessStartId::new("process-1").unwrap(),
        release: Release {
            version: "1.0.0".to_owned(),
            target: "test-target".to_owned(),
            features: Vec::new(),
        },
        agents: Vec::new(),
        roots: vec![RootId::new("repo").unwrap()],
        command_budget: None,
        notice_budget: None,
        stop_cancel: None,
        capabilities: Vec::new(),
        extensions: Vec::new(),
    }
}

pub(crate) fn envelope(hello: &Hello, number: u64, event: BuiltinEvent) -> Message {
    Message::Event(EventEnvelope {
        header: EventHeader {
            stream_id: hello.stream_id.clone(),
            event_number: PositiveCount::new(number).unwrap(),
            occurred_at: Timestamp::from_millis(123).unwrap(),
        },
        event: Event::Builtin(event),
    })
}

pub(crate) async fn bounded<T>(operation: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(5), operation)
        .await
        .expect("test pipe stalled")
}

pub(crate) async fn delivery(receiver: &mut Receiver) -> EventDelivery {
    let Some(Ok(Received::Event(delivery))) = bounded(receiver.next()).await else {
        panic!("expected a committed event");
    };
    delivery
}

pub(crate) fn refused(
    delivery: EventDelivery,
    event_type: &str,
    reason: RefusalReason,
) -> RefusalMarker {
    let StoredEvent::Refused(marker) = delivery.event else {
        panic!("expected a refusal marker");
    };
    assert_eq!(marker.event_type, event_type);
    assert_eq!(marker.reason, reason);
    marker
}

impl Peer {
    pub(crate) async fn send(&mut self, message: &Message) {
        self.send_bytes(&codec::encode(message).unwrap()).await;
    }

    pub(crate) async fn send_bytes(&mut self, bytes: &[u8]) {
        bounded(async {
            self.output.write_all(bytes).await.unwrap();
            self.output.write_all(b"\n").await.unwrap();
        })
        .await;
    }

    pub(crate) async fn send_event_json(&mut self, hello: &Hello, number: u64, event: &str) {
        let stream_id = serde_json::to_string(&hello.stream_id).unwrap();
        let envelope = format!(
            r#"{{"type":"event","streamId":{stream_id},"eventNumber":{number},"occurredAt":123,"event":{event}}}"#
        );
        self.send_bytes(envelope.as_bytes()).await;
    }

    pub(crate) async fn send_event_with_duplicate_report_keys(
        &mut self,
        hello: &Hello,
        number: u64,
        event: BuiltinEvent,
    ) {
        let message = envelope(hello, number, event);
        let json = String::from_utf8(codec::encode(&message).unwrap()).unwrap();
        let event_start = r#""event":{"#;
        let (header, event) = json.split_once(event_start).unwrap();
        let json = format!(r#"{header}{event_start}"report":"tree","report":"changes",{event}"#);
        assert_eq!(codec::decode(json.as_bytes()).unwrap(), message);
        self.send_bytes(json.as_bytes()).await;
    }

    pub(crate) async fn read(&self) -> Option<Message> {
        bounded(self.input.receive())
            .await
            .unwrap()
            .map(|frame| frame.decode().unwrap())
    }

    pub(crate) async fn confirm(&self, hello: &Hello, expected: u64) {
        let message = self.read().await;
        let Some(Message::Confirm(confirm)) = message else {
            panic!("expected confirm, received {message:?}");
        };
        assert_eq!(confirm.stream_id, hello.stream_id);
        assert_eq!(confirm.through_event_number.get(), expected);
    }

    pub(crate) async fn repair(&self) -> ReportRefresh {
        let message = self.read().await;
        let Some(Message::Command(Command::Builtin(BuiltinCommand::ReportRefresh(repair)))) =
            message
        else {
            panic!("expected report.refresh, received {message:?}");
        };
        repair
    }
}
