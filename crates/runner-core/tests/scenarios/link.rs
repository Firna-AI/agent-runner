//! Stream rotation and byte-for-byte event replay after a broken connection.

use std::sync::Arc;

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::events::Event;
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::{AgentEvent, Disk, MemoryDisk, Services};
use runner_receiver::{MemoryStore, Received, StoredEvent};
use serde_json::json;

use tokio::io::AsyncWriteExt;

use crate::support::{
    Call, Host, ScriptedDriver, begin_stdio, bounded, builtin, event, read, ready, send, send_line,
    send_raw, turn, welcome,
};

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

    let saved = disk.load().await.unwrap();
    let offline = Host::spawn(disk.clone(), Services::default());
    let silent = offline.pipe();
    assert!(matches!(read(&*silent).await, Some(Message::Hello(_))));
    offline.shutdown().await;
    assert!(
        disk.load().await.unwrap() == saved,
        "offline shutdown changed the restored stream"
    );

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
async fn welcome_drops_invalid_tools_and_warns_once_before_the_agent_uses_the_valid_tools() {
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
    let mut reply = serde_json::to_value(welcome(&hello, 0)).unwrap();
    reply["tools"] = json!([
        {"name":"bad name", "description":"private offer", "inputSchema":{}},
        {"name":"lookup", "description":"Find a record. SURROGATE", "inputSchema":{}},
        {"name":"run_with_secrets", "description":"Reserved.", "inputSchema":{}},
        {"name":"bad/schema", "description":"private offer", "inputSchema":{}}
    ]);
    let wire = reply.to_string().replace("SURROGATE", r"\ud83d");
    send_line(&mut writer, wire.as_bytes()).await;
    let warning = read(&*reader).await;
    assert!(
        matches!(&warning, Some(Message::Event(event))
        if matches!(&event.event, Event::Builtin(BuiltinEvent::RunnerWarning(warning))
            if warning.diagnostic.code.as_str() == "invalid_backend_tool")),
        "{warning:?}"
    );
    assert!(!format!("{warning:?}").contains("private offer"));
    for _ in 0..3 {
        assert!(matches!(read(&*reader).await, Some(Message::Event(event))
            if !matches!(event.event, Event::Builtin(BuiltinEvent::RunnerWarning(_)))));
    }
    let start_turn = Message::Command(Command::Builtin(BuiltinCommand::Turn(Box::new(turn(
        "thread", "tools",
    )))));
    send_line(&mut writer, &codec::encode(&start_turn).unwrap()).await;
    let start = bounded(starts.recv()).await.unwrap();
    assert_eq!(
        start
            .request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["lookup"]
    );
    assert_eq!(start.request.tools[0].description, "Find a record. �");
    let agent = start.connect();
    agent.event(AgentEvent::Idle);
    for _ in 0..2 {
        assert!(matches!(read(&*reader).await, Some(Message::Event(event))
            if !matches!(event.event, Event::Builtin(BuiltinEvent::RunnerWarning(_)))));
    }
    writer.shutdown().await.unwrap();
    host.wait().await;
}

#[tokio::test]
async fn a_backend_message_reaches_the_agent_with_its_lone_surrogate_replaced() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let turn = turn("thread", "repair");
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));

    send_line(&mut writer, br#"{"type":"message","commandId":"steer","threadId":"thread","turnId":"repair","message":{"id":"extra","text":"Look \ud83d here"}}"#).await;
    let call = tokio::select! {
        call = agent.call() => call,
        event = builtin(&*reader) => panic!("expected a steered message, got {event:?}"),
    };
    let Call::Input(input, _) = call else {
        panic!("expected agent input")
    };
    let message = input.message.unwrap();
    assert_eq!(message.id.as_str(), "extra");
    assert_eq!(message.text, "Look � here");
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
