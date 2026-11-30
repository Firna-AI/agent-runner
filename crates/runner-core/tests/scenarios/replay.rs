//! Durable replay when the backend changes its welcome.

use std::sync::Arc;

use runner_core::protocol::codec::Message;
use runner_core::protocol::envelope::EventEnvelope;
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::{Disk, MemoryDisk, Services};

use crate::support::{Host, read, welcome};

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
