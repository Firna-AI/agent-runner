//! Streaming redaction, steering, and read-only child lifecycle on the wire.

mod close;
mod steering;

use std::sync::Arc;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::MessageId;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::{AgentEvent, ChildEvent, ChildId, Disk, MemoryDisk, ReplyOutput, Services};
use runner_receiver::MemoryStore;

use crate::support::{
    Call, Host, ScriptedDriver, TOKEN, bounded, choice, control, event, ready, send, turn,
};

#[tokio::test]
async fn credentials_split_across_chunks_are_masked_before_the_wire_and_state_file() {
    let disk = Arc::new(MemoryDisk::default());
    let (driver, mut starts) = ScriptedDriver::new();
    let services = Services {
        driver,
        ..Services::default()
    };
    let secret = "test-secret-from-approved-input";
    services
        .filter
        .register_secret(&SensitiveString::new(secret))
        .unwrap();
    let host = Host::spawn(disk.clone(), services);
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let mut command = turn("thread", "mask");
    command.instructions = Some(format!("Avoid {TOKEN}"));
    send(&backend, BuiltinCommand::Turn(Box::new(command.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    assert_eq!(
        start.request.instructions.as_deref(),
        Some("Avoid [redacted]")
    );
    assert_eq!(start.request.credential.token.expose(), TOKEN);
    let agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));

    let id = MessageId::new("reply").unwrap();
    let (first, tail) = TOKEN.split_at(14);
    agent.event(AgentEvent::Output(ReplyOutput::Delta {
        id: id.clone(),
        text: format!("Result {first}"),
    }));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::AssistantDelta(delta) if delta.text == "Result ")
    );
    agent.event(AgentEvent::Output(ReplyOutput::Delta {
        id: id.clone(),
        text: format!("{tail} {secret}."),
    }));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::AssistantDelta(delta) if delta.text == "[redacted] [redacted].")
    );
    agent.event(AgentEvent::Output(ReplyOutput::Completed {
        id,
        text: format!("Result {TOKEN} {secret}."),
        answers: vec![command.message.id],
    }));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::AssistantCompleted(reply) if reply.text == "Result [redacted] [redacted].")
    );
    let bytes = disk.load().await.unwrap().unwrap();
    let persisted = String::from_utf8(bytes).unwrap();
    assert!(
        !persisted.contains(TOKEN) && !persisted.contains(secret) && !persisted.contains(first)
    );
    agent.event(AgentEvent::Idle);
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.state == TurnEndState::Finished)
    );
    host.shutdown().await;
}

#[tokio::test]
async fn stopped_parent_ends_nested_children_from_the_inside_out() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let command = turn("thread", "parent");
    send(&backend, BuiltinCommand::Turn(Box::new(command.clone()))).await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    let child_id = ChildId("first-child".to_owned());
    let mut parent = None;
    let mut child_turns = Vec::new();
    for id in [child_id, ChildId("nested-child".to_owned())] {
        agent.event(AgentEvent::Child(ChildEvent::Started {
            id: id.clone(),
            parent,
            choice: choice(),
            description: None,
        }));
        let BuiltinEvent::ThreadStarted(child) = event(&mut backend).await else {
            panic!("expected thread.started");
        };
        let expected_parent = child_turns
            .last()
            .cloned()
            .unwrap_or_else(|| command.thread_id.clone());
        assert_eq!(child.parent_thread_id, expected_parent);
        assert!(
            matches!(event(&mut backend).await, BuiltinEvent::TurnStarted(start) if start.turn.thread_id == child.thread_id)
        );
        child_turns.push(child.thread_id);
        parent = Some(id);
    }
    send(
        &backend,
        BuiltinCommand::Stop(control("stop-parent", &command)),
    )
    .await;
    assert!(matches!(agent.call().await, Call::Close));
    for thread in child_turns.into_iter().rev().chain([command.thread_id]) {
        assert!(
            matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.turn.thread_id == thread && end.state == TurnEndState::Stopped)
        );
    }
    host.shutdown().await;
}
