//! Malformed input and failed acceptance cannot launch an agent.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::handshake::{AgentOffer, Welcome};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::wire::Count;
use runner_core::transport::Transport;
use runner_core::{
    AgentDriver, AgentError, AgentSession, AgentStart, Disk, DiskError, MemoryDisk, Services,
    async_trait,
};
use runner_receiver::MemoryStore;
use tokio::io::{AsyncWriteExt, DuplexStream, WriteHalf};
use tokio::sync::Semaphore;

use crate::support::{
    Host, ScriptedDriver, bounded, control, event, read, ready, send, send_line, turn,
};

struct Unavailable;

#[async_trait]
impl AgentDriver for Unavailable {
    fn offers(&self) -> Vec<AgentOffer> {
        Vec::new()
    }

    async fn start(&self, _: AgentStart) -> Result<Box<dyn AgentSession>, AgentError> {
        panic!("an unavailable agent must never start");
    }
}

async fn builtin(transport: &dyn Transport) -> BuiltinEvent {
    let Some(Message::Event(event)) = read(transport).await else {
        panic!("expected a numbered event");
    };
    let Event::Builtin(event) = event.event else {
        panic!("expected a builtin event");
    };
    event
}

async fn begin_stdio(host: &Host) -> (Box<dyn Transport>, WriteHalf<DuplexStream>) {
    let (reader, mut writer) = host.stdio_pipe();
    let Some(Message::Hello(hello)) = read(&*reader).await else {
        panic!("expected hello");
    };
    let welcome = Message::Welcome(Welcome {
        protocol_version: hello.protocol_version,
        accepted_protocol_versions: vec![hello.protocol_version],
        stream_id: hello.stream_id,
        confirmed_through: Count::ZERO,
        capabilities: Vec::new(),
        extensions: Vec::new(),
        tools: Vec::new(),
    });
    send_line(&mut writer, &codec::encode(&welcome).unwrap()).await;
    for _ in 0..3 {
        builtin(&*reader).await;
    }
    (reader, writer)
}

#[tokio::test]
async fn invalid_commands_are_reported_and_a_missing_agent_fails_without_starting() {
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver: Arc::new(Unavailable),
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;

    send_line(
        &mut writer,
        br#"{"type":"unsupported.operation","commandId":"other"}"#,
    )
    .await;
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::RunnerWarning(event) if event.diagnostic.code.as_str() == "invalid_command")
    );
    send_line(
        &mut writer,
        br#"{"type":"turn","commandId":"malformed","threadId":"thread","turnId":"malformed"}"#,
    )
    .await;
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::TurnFailed(event) if event.turn.turn_id.as_str() == "malformed" && event.error.code.as_str() == "invalid_command")
    );
    let unavailable = Message::Command(Command::Builtin(BuiltinCommand::Turn(Box::new(turn(
        "thread",
        "unavailable",
    )))));
    send_line(&mut writer, &codec::encode(&unavailable).unwrap()).await;
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::TurnFailed(event) if event.turn.turn_id.as_str() == "unavailable" && event.error.code.as_str() == "agent_unavailable")
    );
    writer.shutdown().await.unwrap();
    host.wait().await;
}

struct DelayedAdmission {
    disk: MemoryDisk,
    started: Semaphore,
    release: Semaphore,
    delayed: AtomicBool,
}

#[async_trait]
impl Disk for DelayedAdmission {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        if bytes
            .windows(b"delayed-turn".len())
            .any(|part| part == b"delayed-turn")
            && !self.delayed.swap(true, Ordering::AcqRel)
        {
            self.started.add_permits(1);
            let permit = self.release.acquire().await.or(Err(DiskError::Write))?;
            permit.forget();
        }
        self.disk.save(bytes).await
    }
}

#[tokio::test]
async fn stop_received_during_admission_save_prevents_the_driver_start() {
    let disk = Arc::new(DelayedAdmission {
        disk: MemoryDisk::default(),
        started: Semaphore::new(0),
        release: Semaphore::new(0),
        delayed: AtomicBool::new(false),
    });
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        disk.clone(),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let command = turn("thread", "delayed-turn");
    let start = Message::Command(Command::Builtin(BuiltinCommand::Turn(Box::new(
        command.clone(),
    ))));
    send_line(&mut writer, &codec::encode(&start).unwrap()).await;
    bounded(disk.started.acquire()).await.unwrap().forget();

    let stop = Message::Command(Command::Builtin(BuiltinCommand::Stop(control(
        "stop-during-save",
        &command,
    ))));
    send_line(&mut writer, &codec::encode(&stop).unwrap()).await;
    let barrier = format!(
        r#"{{"type":"unknown.command","padding":"{}"}}"#,
        "p".repeat(131_072)
    );
    send_line(&mut writer, barrier.as_bytes()).await;
    disk.release.add_permits(1);

    let mut ended = false;
    for _ in 0..2 {
        match builtin(&*reader).await {
            BuiltinEvent::TurnCompleted(end) => {
                assert_eq!(end.turn.turn_id, command.turn_id);
                assert_eq!(end.state, TurnEndState::Stopped);
                assert!(!ended);
                ended = true;
            }
            BuiltinEvent::RunnerWarning(warning) => {
                assert_eq!(warning.diagnostic.code.as_str(), "invalid_command")
            }
            _ => panic!("the blocked turn must never start"),
        }
    }
    assert!(ended && starts.try_recv().is_err());
    writer.shutdown().await.unwrap();
    host.wait().await;
}

#[derive(Default)]
struct FailAdmission {
    disk: MemoryDisk,
    failed: AtomicBool,
}

#[async_trait]
impl Disk for FailAdmission {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        if bytes
            .windows(b"save-test-turn".len())
            .any(|part| part == b"save-test-turn")
            && !self.failed.swap(true, Ordering::AcqRel)
        {
            return Err(DiskError::Write);
        }
        self.disk.save(bytes).await
    }
}

#[tokio::test]
async fn a_failed_admission_save_gives_one_failed_end_and_starts_no_agent() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(FailAdmission::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let turn = turn("thread", "save-test-turn");
    send(&backend, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnFailed(end) if end.turn.turn_id == turn.turn_id && end.error.code.as_str() == "state_save_failed")
    );
    assert!(starts.try_recv().is_err());
    host.shutdown().await;
}
