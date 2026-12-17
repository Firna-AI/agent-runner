//! Stop, durable ends after an abrupt restart, and saved session resume.

use std::sync::Arc;

use runner_core::protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_core::protocol::credentials::{LoginKind, TurnLoginKind};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::CommandId;
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::Agent;
use runner_core::{
    AgentError, AgentEvent, Conversation, FileDisk, MemoryDisk, ReplyOutput, Services,
};
use runner_receiver::{Error, MemoryStore, Receiver};

use crate::support::{
    Call, Host, ScriptedDriver, bounded, control, event, gateway_mut, ready, send, turn,
};

#[tokio::test]
async fn stop_cancels_a_pending_start_and_tombstones_an_unknown_turn() {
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

    let pending = turn("thread", "pending");
    send(&backend, BuiltinCommand::Turn(Box::new(pending.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    send(
        &backend,
        BuiltinCommand::Stop(control("stop-pending", &pending)),
    )
    .await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.turn.turn_id == pending.turn_id && end.state == TurnEndState::Stopped)
    );
    assert!(start.cancelled());

    let unknown = turn("thread", "unknown");
    send(
        &backend,
        BuiltinCommand::Stop(control("stop-unknown", &unknown)),
    )
    .await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.turn.turn_id == unknown.turn_id && end.state == TurnEndState::Stopped)
    );
    assert_ended(&backend, BuiltinCommand::Turn(Box::new(unknown.clone()))).await;
    assert_ended(
        &backend,
        BuiltinCommand::Stop(control("repeat-stop", &unknown)),
    )
    .await;
    assert_ended(&backend, BuiltinCommand::Turn(Box::new(pending))).await;
    send(
        &backend,
        BuiltinCommand::StatsRead(CommandIdentity {
            command_id: CommandId::new("barrier").unwrap(),
        }),
    )
    .await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    assert!(starts.try_recv().is_err());
    host.shutdown().await;
}

#[tokio::test]
async fn a_restart_stops_unfinished_turns_without_starting_them_and_resumes_the_thread() {
    let temp = tempfile::tempdir().unwrap();
    let disk = Arc::new(
        FileDisk::open(temp.path().join("state.json"))
            .await
            .unwrap(),
    );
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
    let initial_hello = backend.hello().clone();
    ready(&mut backend).await;
    let first = turn("thread", "first");
    send(&backend, BuiltinCommand::Turn(Box::new(first.clone()))).await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnStarted(start) if start.turn.turn_id == first.turn_id)
    );
    agent.event(AgentEvent::Conversation(Conversation {
        reference: "saved-conversation".to_owned(),
        login_kind: TurnLoginKind::ApiKey,
    }));
    agent.event(AgentEvent::Output(ReplyOutput::Thinking));
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnThinking(_)
    ));
    let pending = turn("thread-pending", "pending-crash");
    send(&backend, BuiltinCommand::Turn(Box::new(pending.clone()))).await;
    let mut pending_start = bounded(starts.recv()).await.unwrap();
    host.crash().await;
    drop(backend);
    pending_start.wait_cancelled().await;

    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        disk,
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut backend = host.backend(store.clone()).await;
    assert_eq!(backend.hello().stream_id, initial_hello.stream_id);
    assert_ne!(
        backend.hello().process_start_id,
        initial_hello.process_start_id
    );
    let end_turns: Vec<_> = [event(&mut backend).await, event(&mut backend).await]
        .into_iter()
        .map(|event| {
            let BuiltinEvent::TurnCompleted(end) = event else {
                panic!("expected a recovered stopped end");
            };
            assert_eq!(end.state, TurnEndState::Stopped);
            assert!(end.files_unavailable.is_some());
            end.turn.turn_id
        })
        .collect();
    assert!(end_turns.contains(&first.turn_id) && end_turns.contains(&pending.turn_id));
    ready(&mut backend).await;
    assert!(starts.try_recv().is_err());

    assert_ended(&backend, BuiltinCommand::Turn(Box::new(first))).await;
    assert_ended(&backend, BuiltinCommand::Turn(Box::new(pending))).await;
    let mut second = turn("thread", "second");
    second.instructions = Some("Substitute instructions".to_owned());
    gateway_mut(&mut second).login_kind = LoginKind::Token;
    send(&backend, BuiltinCommand::Turn(Box::new(second.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    assert_eq!(start.request.turn.turn_id, second.turn_id);
    assert_eq!(
        start.request.instructions.as_deref(),
        Some("Saved instructions")
    );
    assert_eq!(
        start.request.conversation.as_ref().unwrap().reference,
        "saved-conversation"
    );
    assert_eq!(
        start.request.conversation.as_ref().unwrap().login_kind,
        TurnLoginKind::ApiKey
    );
    start.fail(AgentError::ResumeFailed);
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnFailed(end) if end.turn.turn_id == second.turn_id && end.error.code.as_str() == "resume_failed")
    );
    host.shutdown().await;
}

async fn assert_ended(backend: &Receiver, command: BuiltinCommand) {
    assert_eq!(
        bounded(backend.commands().send(Command::Builtin(command))).await,
        Err(Error::TurnEnded)
    );
}

#[tokio::test]
async fn busy_threads_fail_independently_and_shutdown_closes_running_agents_before_the_end() {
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
    let first = turn("thread", "run");
    send(&backend, BuiltinCommand::Turn(Box::new(first.clone()))).await;
    let mut active = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    let busy = turn("thread", "busy");
    send(&backend, BuiltinCommand::Turn(Box::new(busy.clone()))).await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnFailed(end) if end.turn.turn_id == busy.turn_id && end.error.code.as_str() == "thread_busy")
    );
    let other = turn("other-thread", "other");
    send(&backend, BuiltinCommand::Turn(Box::new(other.clone()))).await;
    let mut second = bounded(starts.recv()).await.unwrap().connect();
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnStarted(start) if start.turn.turn_id == other.turn_id)
    );

    send(
        &backend,
        BuiltinCommand::Stop(control("stop-active", &first)),
    )
    .await;
    assert!(matches!(active.call().await, Call::Close));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.turn.turn_id == first.turn_id && end.state == TurnEndState::Stopped)
    );
    let mut mismatch = turn("thread", "mismatch");
    mismatch.choice.agent = Agent::Claude;
    send(&backend, BuiltinCommand::Turn(Box::new(mismatch.clone()))).await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnFailed(end) if end.turn.turn_id == mismatch.turn_id && end.error.code.as_str() == "agent_mismatch")
    );

    let shutdown = tokio::spawn(host.shutdown());
    assert!(matches!(second.call().await, Call::Close));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.turn.turn_id == other.turn_id && end.state == TurnEndState::Stopped)
    );
    bounded(shutdown).await.unwrap();
    assert!(bounded(backend.next()).await.is_none());
}
