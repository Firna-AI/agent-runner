//! Turn admission and Stop while the initial state save is in flight.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{AttachmentId, MessageId};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::stop::{StopCancel, StopCancelResult};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::McpServer;
use runner_core::protocol::wire::PositiveCount;
use runner_core::{AgentEvent, Disk, DiskError, MemoryDisk, Services, async_trait};
use runner_receiver::MemoryStore;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

use crate::support::{
    Host, ScriptedDriver, begin_stdio, bounded, builtin, control, event, read, ready, send,
    send_line, send_raw, send_wire, turn,
};

#[tokio::test]
async fn mcp_values_are_masked_from_eight_unicode_scalars() {
    let (driver, mut starts) = ScriptedDriver::new();
    let services = Services {
        driver,
        ..Services::default()
    };
    let filter = services.filter.clone();
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let (reader, mut writer) = begin_stdio(&host).await;
    let mut command = turn("thread", "mcp-values");
    command.message.id = MessageId::new("msg-1").unwrap();
    command.mcp_servers = Some(BTreeMap::from([
        (
            "local".to_owned(),
            McpServer::Stdio {
                command: "fixture".to_owned(),
                args: Vec::new(),
                env: BTreeMap::from([
                    ("PYTHONUNBUFFERED".to_owned(), SensitiveString::new("1")),
                    ("MCP_TOKEN".to_owned(), SensitiveString::new("mcp-env8")),
                ]),
            },
        ),
        (
            "remote".to_owned(),
            McpServer::Http {
                url: SensitiveString::new("https://mcp.example"),
                headers: BTreeMap::from([
                    ("short".to_owned(), SensitiveString::new("αβγδεζη")),
                    ("long".to_owned(), SensitiveString::new("áéíóúüñç")),
                ]),
            },
        ),
    ]));
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(command))).await;
    let start = bounded(async {
        tokio::select! {
            start = starts.recv() => Ok(start.unwrap()),
            event = builtin(&*reader) => Err(event),
        }
    })
    .await
    .expect("the MCP switch value permits admission");
    assert_eq!(
        filter.text("1 αβγδεζη áéíóúüñç mcp-env8").unwrap(),
        "1 αβγδεζη [redacted] [redacted]"
    );
    let agent = start.connect();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));
    agent.event(AgentEvent::Idle);
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnCompleted(_)
    ));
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

    let duplicate = StopCancel {
        request: PositiveCount::ONE,
        stop: control(command.command_id.as_str(), &turn("other", "unknown")),
    };
    send_wire(&mut writer, Message::StopCancel(duplicate)).await;
    assert_eq!(
        read(&*reader).await,
        Some(Message::StopCancelResult(StopCancelResult {
            request: PositiveCount::ONE,
            known: true,
        }))
    );
    for request in [2, 3].map(|number| PositiveCount::new(number).unwrap()) {
        let cancel = StopCancel {
            request,
            stop: control(&format!("cancel-{}", request.get()), &command),
        };
        send_wire(&mut writer, Message::StopCancel(cancel)).await;
        assert_eq!(
            read(&*reader).await,
            Some(Message::StopCancelResult(StopCancelResult {
                request,
                known: true,
            }))
        );
    }
    send_line(&mut writer, br#"{"type":"unknown.command"}"#).await;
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

struct FailAdmission {
    disk: MemoryDisk,
    failed: AtomicBool,
    open_record: &'static [u8],
}

#[async_trait]
impl Disk for FailAdmission {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        if bytes
            .windows(self.open_record.len())
            .any(|part| part == self.open_record)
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
        Arc::new(FailAdmission {
            disk: MemoryDisk::default(),
            failed: AtomicBool::new(false),
            open_record: br#""save-test-turn":{"Open""#,
        }),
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

#[tokio::test]
async fn an_unresolved_attachment_is_refused_before_reserving_an_open_turn() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(FailAdmission {
            disk: MemoryDisk::default(),
            failed: AtomicBool::new(false),
            open_record: br#""missing-attachment":{"Open""#,
        }),
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let mut turn = turn("thread", "missing-attachment");
    turn.attachments = Some(vec![AttachmentId::new("missing").unwrap()]);
    send(&backend, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    let end = event(&mut backend).await;
    assert!(
        matches!(&end, BuiltinEvent::TurnFailed(end)
        if end.turn.turn_id == turn.turn_id && end.error.code.as_str() == "attachment_missing"
        && end.user_message_ids == [turn.message.id]),
        "unexpected outcome {end:?}"
    );
    assert!(starts.try_recv().is_err());
    host.shutdown().await;
}
