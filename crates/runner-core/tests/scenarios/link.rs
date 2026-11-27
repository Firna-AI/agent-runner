//! Stream rotation and byte-for-byte event replay after a broken connection.

use std::sync::Arc;

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::events::Event;
use runner_core::protocol::handshake::{Hello, PROTOCOL_VERSION, Welcome};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::wire::Count;
use runner_core::{Disk, MemoryDisk, Services};
use runner_receiver::{MemoryStore, Received, StoredEvent};

use tokio::io::AsyncWriteExt;

use crate::support::{
    Call, Host, ScriptedDriver, bounded, event, read, ready, send, send_line, turn,
};

fn welcome(hello: &Hello, through: u64) -> Message {
    Message::Welcome(Welcome {
        protocol_version: PROTOCOL_VERSION,
        accepted_protocol_versions: vec![PROTOCOL_VERSION],
        stream_id: hello.stream_id.clone(),
        confirmed_through: Count::new(through).unwrap(),
        capabilities: Vec::new(),
        extensions: Vec::new(),
        tools: Vec::new(),
    })
}

#[tokio::test]
async fn stale_welcome_closes_the_old_pipe_and_offers_a_fresh_stream() {
    let host = Host::spawn(Arc::new(MemoryDisk::default()), Services::default());
    let stale = host.pipe();
    let Some(Message::Hello(old)) = read(&*stale).await else {
        panic!("expected the restored hello");
    };
    stale.send(&welcome(&old, 2)).await.unwrap();
    assert!(read(&*stale).await.is_none());

    let store = Arc::new(MemoryStore::default());
    let mut backend = host.backend(store.clone()).await;
    assert_ne!(backend.hello().stream_id, old.stream_id);
    assert_eq!(backend.hello().process_start_id, old.process_start_id);
    ready(&mut backend).await;
    let receipts = store
        .receipts(&backend.hello().runner_id, &backend.hello().stream_id)
        .unwrap();
    assert_eq!(
        receipts
            .iter()
            .map(|receipt| receipt.event_number.get())
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    host.shutdown().await;
}

#[tokio::test]
async fn unconfirmed_output_is_already_durable_and_resends_unchanged_on_a_new_pipe() {
    let disk = Arc::new(MemoryDisk::default());
    let host = Host::spawn(disk.clone(), Services::default());
    let raw = host.pipe();
    let Some(Message::Hello(hello)) = read(&*raw).await else {
        panic!("expected hello");
    };
    raw.send(&welcome(&hello, 0)).await.unwrap();
    let Some(Message::Event(first)) = read(&*raw).await else {
        panic!("expected a numbered report");
    };
    let saved: serde_json::Value =
        serde_json::from_slice(&disk.load().await.unwrap().unwrap()).unwrap();
    assert_eq!(saved["outbox"][0], serde_json::to_value(&first).unwrap());
    drop(raw);
    host.allow_reconnect();

    let store = Arc::new(MemoryStore::default());
    let mut backend = host.backend(store.clone()).await;
    assert_eq!(backend.hello().stream_id, hello.stream_id);
    assert_eq!(backend.hello().process_start_id, hello.process_start_id);
    let Some(Ok(Received::Event(delivery))) = bounded(backend.next()).await else {
        panic!("expected the replayed report");
    };
    let StoredEvent::Builtin(replay) = delivery.event else {
        panic!("expected a builtin replay");
    };
    let sent = codec::encode(&Message::Event(first.clone())).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&sent).unwrap(),
        serde_json::to_value(&replay).unwrap()
    );
    assert!(matches!(replay.event, BuiltinEvent::FilesUnavailable(_)));
    host.shutdown().await;
}

#[tokio::test]
async fn restart_rotation_checks_the_old_counter_before_numbering_recovery_ends() {
    let disk = Arc::new(MemoryDisk::default());
    let store = Arc::new(MemoryStore::default());
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        disk.clone(),
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut backend = host.backend(store.clone()).await;
    ready(&mut backend).await;
    let command = turn("thread", "restore");
    send(&backend, BuiltinCommand::Turn(Box::new(command.clone()))).await;
    let mut start = bounded(starts.recv()).await.unwrap();
    let old_stream = backend.hello().stream_id.clone();
    host.crash().await;
    start.wait_cancelled().await;
    drop(backend);

    let host = Host::spawn(disk, Services::default());
    let stale = host.pipe();
    let Some(Message::Hello(hello)) = read(&*stale).await else {
        panic!("expected old stream hello");
    };
    assert_eq!(hello.stream_id, old_stream);
    stale.send(&welcome(&hello, 4)).await.unwrap();
    assert!(read(&*stale).await.is_none());
    let mut backend = host.backend(store).await;
    assert_ne!(backend.hello().stream_id, old_stream);
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.turn.turn_id == command.turn_id && end.state == TurnEndState::Stopped)
    );
    ready(&mut backend).await;
    host.shutdown().await;
}

#[tokio::test]
async fn stdio_eof_keeps_output_open_until_the_running_turn_has_its_end() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = host.stdio_pipe();
    let Some(Message::Hello(hello)) = read(&*reader).await else {
        panic!("expected hello");
    };
    send_line(&mut writer, &codec::encode(&welcome(&hello, 0)).unwrap()).await;
    for _ in 0..3 {
        assert!(matches!(read(&*reader).await, Some(Message::Event(_))));
    }
    let command = turn("thread", "stdio");
    let wire = Message::Command(Command::Builtin(BuiltinCommand::Turn(Box::new(
        command.clone(),
    ))));
    send_line(&mut writer, &codec::encode(&wire).unwrap()).await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(
        matches!(read(&*reader).await, Some(Message::Event(event)) if matches!(event.event, Event::Builtin(BuiltinEvent::TurnStarted(_))))
    );
    writer.shutdown().await.unwrap();
    assert!(matches!(agent.call().await, Call::Close));
    let Some(Message::Event(event)) = read(&*reader).await else {
        panic!("expected the stopped end on stdout");
    };
    assert!(
        matches!(event.event, Event::Builtin(BuiltinEvent::TurnCompleted(end)) if end.turn.turn_id == command.turn_id && end.state == TurnEndState::Stopped)
    );
    assert!(read(&*reader).await.is_none());
    host.wait().await;
}
