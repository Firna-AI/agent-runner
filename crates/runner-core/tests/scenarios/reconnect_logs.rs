//! Reconnect diagnostics retain typed causes without exposing the peer payload.

use std::fmt::Debug;
use std::sync::{Arc, Mutex};

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::error::Error as ProtocolError;
use runner_core::transport::error::Error as TransportError;
use runner_core::{MemoryDisk, Services};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

use crate::support::{Host, TOKEN, read, turn};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<Fields>>>);

#[derive(Debug, Default)]
struct Fields(Vec<(String, String)>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0.push((field.name().to_owned(), format!("{value:?}")));
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields);
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

#[tokio::test]
async fn reconnect_warnings_record_redacted_typed_causes_for_open_and_session_errors() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let host = Host::spawn(Arc::new(MemoryDisk::default()), Services::default());
    host.fail_connection(
        TransportError::Protocol {
            source: ProtocolError::UnknownType {
                type_name: TOKEN.to_owned(),
            },
        }
        .into(),
    );
    host.allow_reconnect();
    let pipe = host.pipe();
    assert!(matches!(read(&*pipe).await, Some(Message::Hello(_))));
    pipe.send(&Message::Command(Command::Builtin(BuiltinCommand::Turn(
        Box::new(turn("thread", "wrong-welcome")),
    ))))
    .await
    .unwrap();
    assert_eq!(read(&*pipe).await, None);
    host.shutdown().await;
    let logs = capture.0.lock().unwrap();
    assert!(!format!("{logs:?}").contains(TOKEN));
    let causes: Vec<_> = logs
        .iter()
        .flat_map(|fields| &fields.0)
        .filter(|(name, _)| name == "cause")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(
        causes,
        [
            "Transport(Protocol { source: [runner-protocol] unknown message type })",
            "Welcome",
        ]
    );
}
