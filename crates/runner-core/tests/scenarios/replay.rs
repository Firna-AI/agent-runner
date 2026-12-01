//! Durable replay when the backend changes its welcome.

use std::sync::Arc;

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::envelope::EventEnvelope;
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::turn_events::TurnContext;
use runner_core::{AgentEvent, ChildEvent, ChildId, Disk, MemoryDisk, ReplyOutput, Services};
use runner_receiver::{
    CommandPreparation, MemoryStore, Received, RunnerStore, StoredEvent, ThreadCommand, TurnStatus,
};

use crate::support::{
    Host, ScriptedDriver, bounded, choice, control, event, read, ready, send, turn, welcome,
};

use super::services::Extension;

#[tokio::test]
async fn declined_extension_is_replaced_at_its_saved_number_and_replay_continues() {
    let disk = Arc::new(MemoryDisk::default());
    let host = Host::spawn(
        disk.clone(),
        Services {
            extensions: vec![Arc::new(Extension)],
            ..Services::default()
        },
    );
    let first = host.pipe();
    let Some(Message::Hello(hello)) = read(&*first).await else {
        panic!("expected hello");
    };
    let Message::Welcome(mut accepted) = welcome(&hello, 0) else {
        unreachable!();
    };
    accepted.extensions = hello.extensions.clone();
    first.send(&Message::Welcome(accepted)).await.unwrap();
    for _ in 0..2 {
        assert!(matches!(read(&*first).await, Some(Message::Event(_))));
    }
    let Some(Message::Event(optional)) = read(&*first).await else {
        panic!("expected the initial extension event");
    };
    assert!(matches!(optional.event, Event::Extension(_)));
    let Some(Message::Event(ready)) = read(&*first).await else {
        panic!("expected runner.ready after the extension event");
    };
    assert!(matches!(
        ready.event,
        Event::Builtin(BuiltinEvent::RunnerReady)
    ));
    drop(first);
    host.allow_reconnect();

    let second = host.pipe();
    let Some(Message::Hello(hello)) = read(&*second).await else {
        panic!("expected reconnect hello");
    };
    second.send(&welcome(&hello, 0)).await.unwrap();
    for _ in 0..2 {
        assert!(matches!(read(&*second).await, Some(Message::Event(_))));
    }
    let replay = read(&*second).await;
    assert!(
        matches!(&replay, Some(Message::Event(EventEnvelope {
            header, event: Event::Builtin(BuiltinEvent::RunnerWarning(warning)),
        })) if *header == optional.header && warning.diagnostic.code.as_str() == "event_withheld"),
        "expected a warning at the original event number, got {replay:?}"
    );
    assert!(matches!(read(&*second).await, Some(Message::Event(event)) if event == ready));
    let saved: serde_json::Value =
        serde_json::from_slice(&disk.load().await.unwrap().unwrap()).unwrap();
    assert_eq!(saved["outbox"][2]["event"]["code"], "event_withheld");
    host.shutdown().await;
}

#[tokio::test]
async fn lower_welcome_rotates_and_delivers_the_unconfirmed_suffix_in_order() {
    let host = Host::spawn(Arc::new(MemoryDisk::default()), Services::default());
    let first = host.pipe();
    let Some(Message::Hello(old)) = read(&*first).await else {
        panic!("expected hello");
    };
    first.send(&welcome(&old, 0)).await.unwrap();
    for _ in 0..3 {
        assert!(matches!(read(&*first).await, Some(Message::Event(_))));
    }
    drop(first);
    host.allow_reconnect();

    let second = host.pipe();
    assert!(matches!(read(&*second).await, Some(Message::Hello(hello)) if hello == old));
    second.send(&welcome(&old, 3)).await.unwrap();
    let command = turn("thread", "carried-stop");
    let id = TurnContext {
        thread_id: command.thread_id.clone(),
        turn_id: command.turn_id.clone(),
    };
    let store = Arc::new(MemoryStore::default());
    assert_eq!(
        store
            .prepare_command(
                &old.runner_id,
                &old.stream_id,
                &ThreadCommand {
                    thread_id: id.thread_id.clone(),
                    register_turn: Some(id.turn_id.clone()),
                    check_turn_only: false,
                    notice_ids: Vec::new(),
                }
            )
            .await
            .unwrap(),
        CommandPreparation::Ready {
            read_notice_ids: Default::default(),
        }
    );
    second
        .send(&Message::Command(Command::Builtin(BuiltinCommand::Stop(
            control("stop-carried", &command),
        ))))
        .await
        .unwrap();
    let mut suffix = Vec::new();
    for number in 4..=7 {
        let Some(Message::Event(event)) = read(&*second).await else {
            panic!("expected an unconfirmed event");
        };
        assert_eq!(event.header.event_number.get(), number);
        suffix.push(event);
    }
    assert!(suffix.iter().any(|event| matches!(&event.event,
        Event::Builtin(BuiltinEvent::TurnCompleted(end)) if end.turn == id)));
    drop(second);
    host.allow_reconnect();

    let stale = host.pipe();
    assert!(matches!(read(&*stale).await, Some(Message::Hello(hello)) if hello == old));
    stale.send(&welcome(&old, 1)).await.unwrap();
    let after_stale = read(&*stale).await;
    assert!(
        after_stale.is_none(),
        "expected rotation, got {after_stale:?}"
    );

    let mut backend = host.backend(store.clone()).await;
    assert_ne!(backend.hello().stream_id, old.stream_id);
    assert_eq!(backend.hello().process_start_id, old.process_start_id);
    for (number, previous) in (1..).zip(suffix) {
        let Some(Ok(Received::Event(delivery))) = bounded(backend.next()).await else {
            panic!("expected a carried event");
        };
        let StoredEvent::Builtin(event) = delivery.event else {
            panic!("expected a carried builtin event");
        };
        assert_eq!(event.header.stream_id, backend.hello().stream_id);
        assert_eq!(event.header.event_number.get(), number);
        assert_eq!(event.header.occurred_at, previous.header.occurred_at);
        assert_eq!(Event::Builtin(event.event), previous.event);
    }
    assert_eq!(
        store
            .turn_status(&old.runner_id, &old.stream_id, &id)
            .unwrap(),
        Some(TurnStatus::Ended)
    );
    host.shutdown().await;
}

#[tokio::test]
async fn lower_welcome_preserves_a_child_end_after_its_start_was_confirmed() {
    let store = Arc::new(MemoryStore::default());
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut first = host.backend(store.clone()).await;
    let old = first.hello().clone();
    ready(&mut first).await;
    send(
        &first,
        BuiltinCommand::Turn(Box::new(turn("thread", "parent"))),
    )
    .await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut first).await,
        BuiltinEvent::TurnStarted(_)
    ));
    let id = ChildId("child".to_owned());
    agent.event(AgentEvent::Child(ChildEvent::Started {
        id: id.clone(),
        parent: None,
        choice: choice(),
        description: None,
    }));
    assert!(matches!(
        event(&mut first).await,
        BuiltinEvent::ThreadStarted(_)
    ));
    let BuiltinEvent::TurnStarted(start) = event(&mut first).await else {
        panic!("expected child turn.started");
    };
    drop(first);
    host.allow_reconnect();

    let second = host.pipe();
    assert!(matches!(read(&*second).await, Some(Message::Hello(hello)) if hello == old));
    second.send(&welcome(&old, 6)).await.unwrap();
    for _ in 0..3 {
        assert!(matches!(read(&*second).await, Some(Message::Event(_))));
    }
    agent.event(AgentEvent::Child(ChildEvent::Output {
        id: id.clone(),
        output: ReplyOutput::Thinking,
    }));
    agent.event(AgentEvent::Child(ChildEvent::Exited { id, error: None }));
    assert!(matches!(read(&*second).await, Some(Message::Event(event))
        if matches!(&event.event, Event::Builtin(BuiltinEvent::TurnThinking(turn)) if *turn == start.turn)));
    assert!(matches!(read(&*second).await, Some(Message::Event(event))
        if matches!(&event.event, Event::Builtin(BuiltinEvent::TurnCompleted(end)) if end.turn == start.turn)));
    drop(second);
    host.allow_reconnect();

    let stale = host.pipe();
    assert!(matches!(read(&*stale).await, Some(Message::Hello(hello)) if hello == old));
    stale.send(&welcome(&old, 5)).await.unwrap();
    assert!(read(&*stale).await.is_none());
    let mut fresh = host.backend(store).await;
    assert_ne!(fresh.hello().stream_id, old.stream_id);
    let announcement = event(&mut fresh).await;
    assert!(
        matches!(&announcement, BuiltinEvent::ThreadStarted(child) if child.thread_id == start.turn.thread_id),
        "expected a child announcement before replay, got {announcement:?}"
    );
    assert!(
        matches!(event(&mut fresh).await, BuiltinEvent::TurnStarted(carried) if carried == start)
    );
    ready(&mut fresh).await;
    assert!(
        matches!(event(&mut fresh).await, BuiltinEvent::TurnThinking(turn) if turn == start.turn)
    );
    let Some(Ok(Received::Event(delivery))) = bounded(fresh.next()).await else {
        panic!("expected the carried child end");
    };
    assert_eq!(delivery.ended_turn, Some(start.turn));
    host.shutdown().await;
}
