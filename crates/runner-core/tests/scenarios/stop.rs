//! Stop cancellation and fallback over the wire.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::stop::{StopCancel, StopCancelResult};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::TurnCommand;
use runner_core::protocol::wire::{Count, PositiveCount};
use runner_core::transport::Transport;
use runner_core::{Disk, DiskError, Error, MemoryDisk, Services, async_trait};
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, DuplexStream, WriteHalf};
use tokio::sync::Notify;

use crate::support::{
    Host, ScriptedDriver, begin_stdio, begin_stdio_with, bounded, builtin, control, read,
    send_line, send_raw, send_wire, turn, welcome,
};

use super::file_pressure::{HeldFiles, upload};

#[tokio::test]
async fn a_stop_cancel_miss_allows_a_fallback_with_the_same_command_id() {
    let host = Host::spawn(Arc::new(MemoryDisk::default()), Services::default());
    let (reader, mut writer) = begin_stdio(&host).await;
    send_line(
        &mut writer,
        br#"{"type":"stop.cancel","request":1,"commandId":"stop-unseen","threadId":"thread","turnId":"unseen"}"#,
    )
    .await;
    assert_eq!(
        read(&*reader).await,
        Some(Message::StopCancelResult(StopCancelResult {
            request: PositiveCount::ONE,
            known: false,
        }))
    );

    send_fallback_stop(&mut writer).await;
    send_line(&mut writer, br#"{"type":"unknown.command"}"#).await;
    let BuiltinEvent::TurnCompleted(end) = builtin(&*reader).await else {
        panic!("the fallback Stop must complete the unseen turn");
    };
    assert_eq!(end.turn.thread_id.as_str(), "thread");
    assert_eq!(end.turn.turn_id.as_str(), "unseen");
    assert_eq!(end.state, TurnEndState::Stopped);
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::RunnerWarning(warning) if warning.diagnostic.code.as_str() == "invalid_command"
    ));
    writer.shutdown().await.unwrap();
    assert_eq!(read(&*reader).await, None);
    host.wait().await;
}

#[tokio::test]
async fn a_fallback_stop_renews_only_ordinary_credit_with_both_budgets() {
    let host = Host::spawn(Arc::new(MemoryDisk::default()), Services::default());
    let (reader, mut writer) = begin_stdio_with(&host, |hello| {
        let Message::Welcome(mut accepted) = welcome(hello, 0) else {
            unreachable!();
        };
        assert!(
            hello
                .command_budget
                .is_some_and(|count| count > Count::ZERO)
        );
        assert!(hello.notice_budget.is_some_and(|count| count > Count::ZERO));
        accepted.command_budget = hello.command_budget;
        accepted.notice_budget = hello.notice_budget;
        Message::Welcome(accepted)
    })
    .await;
    send_fallback_stop(&mut writer).await;

    let grant = loop {
        let frame = bounded(reader.receive()).await.unwrap().unwrap();
        let value: Value = serde_json::from_slice(frame.as_bytes()).unwrap();
        if value["type"] == "command.budget" {
            break value;
        }
        assert_eq!(value["type"], "event");
    };
    assert_eq!(
        grant,
        json!({"type":"command.budget", "commands":1, "notices":0})
    );
    writer.shutdown().await.unwrap();
    host.wait().await;
}

async fn send_fallback_stop(writer: &mut WriteHalf<DuplexStream>) {
    send_line(
        writer,
        br#"{"type":"stop","commandId":"stop-unseen","threadId":"thread","turnId":"unseen"}"#,
    )
    .await;
}

#[tokio::test]
async fn shutdown_ends_an_acknowledged_stop_behind_an_attachment_upload() {
    shutdown_behind_an_attachment_upload(false).await;
}

#[tokio::test]
async fn shutdown_ends_a_pending_turn_when_a_queued_stop_is_retried() {
    shutdown_behind_an_attachment_upload(true).await;
}

async fn shutdown_behind_an_attachment_upload(retry_stop: bool) {
    let files = Arc::new(HeldFiles::default());
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            files: files.clone(),
            ..Services::default()
        },
        |settings| settings.files.context_folder = true,
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    send_raw(&mut writer, upload("thread")).await;
    bounded(files.entered.notified()).await;
    let target = turn("thread", "held-upload");
    let mut request = PositiveCount::ONE;
    if retry_stop {
        send_raw(&mut writer, BuiltinCommand::Stop(control("stop", &target))).await;
        assert_stop_result(&*reader, &mut writer, &target, request, false).await;
        request = request.next().unwrap();
    }
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(target.clone()))).await;
    assert_stop_result(&*reader, &mut writer, &target, request, true).await;

    writer.shutdown().await.unwrap();
    assert_stopped_end(&*reader, &target).await;
    assert!(starts.try_recv().is_err());
    host.wait().await;
}

#[tokio::test]
async fn shutdown_ends_an_acknowledged_stop_for_a_turn_in_the_engine_inbox() {
    let disk = Arc::new(FailedSave::default());
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        disk.clone(),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    disk.fail.store(true, Ordering::Release);
    send_raw(
        &mut writer,
        BuiltinCommand::Stop(control("hold-engine", &turn("other", "unknown"))),
    )
    .await;
    bounded(disk.entered.notified()).await;
    let target = turn("thread", "inbox");
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(target.clone()))).await;
    send_raw(
        &mut writer,
        BuiltinCommand::Turn(Box::new(turn("other", "unacknowledged"))),
    )
    .await;
    assert_stop_result(&*reader, &mut writer, &target, PositiveCount::ONE, true).await;

    disk.release.notify_one();
    assert_stopped_end(&*reader, &target).await;
    assert!(starts.try_recv().is_err());
    assert!(matches!(
        host.result().await,
        Err(Error::Disk(DiskError::Write))
    ));
}

async fn assert_stop_result(
    reader: &dyn Transport,
    writer: &mut WriteHalf<DuplexStream>,
    turn: &TurnCommand,
    request: PositiveCount,
    known: bool,
) {
    send_wire(
        writer,
        Message::StopCancel(StopCancel {
            request,
            stop: control("stop", turn),
        }),
    )
    .await;
    assert_eq!(
        read(reader).await,
        Some(Message::StopCancelResult(StopCancelResult {
            request,
            known
        }))
    );
}

async fn assert_stopped_end(reader: &dyn Transport, target: &TurnCommand) {
    assert!(
        matches!(
            read(reader).await,
            Some(Message::Event(event))
            if matches!(&event.event, Event::Builtin(BuiltinEvent::TurnCompleted(end))
                    if end.turn.thread_id == target.thread_id && end.turn.turn_id == target.turn_id
                        && end.state == TurnEndState::Stopped)
        ),
        "shutdown must send the acknowledged turn's stopped end"
    );
    assert_eq!(read(reader).await, None);
}

#[derive(Default)]
struct FailedSave {
    disk: MemoryDisk,
    fail: AtomicBool,
    entered: Notify,
    release: Notify,
}

#[async_trait]
impl Disk for FailedSave {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        if self.fail.swap(false, Ordering::AcqRel) {
            self.entered.notify_one();
            self.release.notified().await;
            return Err(DiskError::Write);
        }
        self.disk.save(bytes).await
    }
}
