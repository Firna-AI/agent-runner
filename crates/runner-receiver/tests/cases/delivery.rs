//! Extension dispatch and connection-local replies over pipes.

use std::sync::Arc;

use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::Command;
use runner_receiver::protocol::envelope::{EventEnvelope, EventHeader};
use runner_receiver::protocol::events::Event;
use runner_receiver::protocol::extensions::{
    ExtensionCommand, ExtensionEvent, ExtensionName, ExtensionType,
};
use runner_receiver::protocol::files::reads::{FileError, FileReadOutcome, FileReadReply};
use runner_receiver::protocol::ids::CommandId;
use runner_receiver::protocol::replies::Reply;
use runner_receiver::protocol::sensitive::JsonObject;
use runner_receiver::protocol::wire::{False, PositiveCount, Timestamp};
use runner_receiver::{Error, MemoryStore, Received, StoredEvent};

use crate::support::{bounded, connected, delivery, hello};

#[tokio::test]
async fn routes_negotiated_extension_events_and_keeps_replies_out_of_the_outbox() {
    let store = Arc::new(MemoryStore::default());
    let mut hello = hello();
    hello.extensions = vec![ExtensionName::new("example").unwrap()];
    let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
    let commands = receiver.commands();
    let extension = ExtensionType::new("ext.example.report").unwrap();
    let inactive = ExtensionCommand::new(
        ExtensionType::new("ext.other.report").unwrap(),
        CommandId::new("other-command").unwrap(),
        JsonObject::default(),
    )
    .unwrap();
    assert_eq!(
        commands.send(Command::Extension(inactive)).await,
        Err(Error::ExtensionNotActive)
    );
    let command = Command::Extension(
        ExtensionCommand::new(
            extension.clone(),
            CommandId::new("extension-command").unwrap(),
            JsonObject::default(),
        )
        .unwrap(),
    );
    commands.send(command.clone()).await.unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(command)));

    let reply = Reply::FileRead(FileReadReply {
        command_id: CommandId::new("read-command").unwrap(),
        result: FileReadOutcome::Failure {
            ok: False::default(),
            error: FileError::NotFound {
                message: "missing file".to_owned(),
            },
        },
    });
    peer.send(&Message::Reply(reply.clone())).await;
    assert!(
        matches!(bounded(receiver.next()).await, Some(Ok(Received::Reply(actual))) if actual == reply)
    );

    let header = EventHeader {
        stream_id: hello.stream_id.clone(),
        event_number: PositiveCount::ONE,
        occurred_at: Timestamp::from_millis(123).unwrap(),
    };
    let event = ExtensionEvent::new(extension, JsonObject::default()).unwrap();
    peer.send(&Message::Event(EventEnvelope {
        header,
        event: Event::Extension(event.clone()),
    }))
    .await;
    assert!(
        matches!(delivery(&mut receiver).await.event, StoredEvent::Extension(actual) if actual.event == event)
    );
    peer.confirm(&hello, 1).await;
    assert_eq!(
        store
            .receipts(&hello.runner_id, &hello.stream_id)
            .unwrap()
            .len(),
        1
    );
}
