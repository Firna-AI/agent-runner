//! Slow file operations keep unrelated intake and priority Stop responsive.

use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use runner_core::file_service::FileOperations;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::files::AttachmentPut;
use runner_core::protocol::files::reports::FilesUnavailable;
use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::ids::{AttachmentId, CommandId, ThreadId};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::MessageCommand;
use runner_core::protocol::wire::{Count, PositiveCount};
use runner_core::{
    FileReport, FileReporter, MemoryDisk, ReportRequest, ServiceError, Services, async_trait,
};
use tokio::sync::Notify;

use crate::support::{
    Host, ScriptedDriver, begin_stdio, bounded, builtin, control, send_raw, turn,
};

#[tokio::test]
async fn a_pending_attachment_upload_does_not_hold_another_thread() {
    let (driver, mut starts) = ScriptedDriver::new();
    let files = Arc::new(HeldFiles::default());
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
    send_raw(&mut writer, upload("uploading")).await;
    bounded(files.entered.notified()).await;
    send_raw(
        &mut writer,
        BuiltinCommand::Turn(Box::new(turn("other", "turn"))),
    )
    .await;
    let next = tokio::time::timeout(Duration::from_secs(2), starts.recv()).await;
    assert!(
        matches!(next, Ok(Some(ref start)) if start.request.turn.thread_id.as_str() == "other"),
        "the upload held the unrelated turn"
    );
    let _agent = next.unwrap().unwrap().connect();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn stop_ends_a_turn_waiting_for_a_missing_attachment() {
    let files = Arc::new(HeldFiles::default());
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            files: files.clone(),
            ..Services::default()
        },
        |settings| settings.files.context_folder = true,
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let mut start = turn("thread", "turn");
    start.attachments = Some(vec![AttachmentId::new("file").unwrap()]);
    let stop = control("stop", &start);
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(start))).await;
    bounded(files.entered.notified()).await;
    send_raw(&mut writer, BuiltinCommand::Stop(stop)).await;
    let end = tokio::time::timeout(Duration::from_secs(2), builtin(&*reader)).await;
    assert!(
        matches!(end, Ok(BuiltinEvent::TurnCompleted(end)) if end.state == TurnEndState::Stopped),
        "Stop did not end the pending turn"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn an_orphan_message_does_not_hold_a_stop_behind_attachment_io() {
    let files = Arc::new(HeldFiles::default());
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            files: files.clone(),
            ..Services::default()
        },
        |settings| settings.files.context_folder = true,
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let target = turn("thread", "unknown-turn");
    send_raw(
        &mut writer,
        BuiltinCommand::Message(MessageCommand {
            command_id: CommandId::new("orphan-message").unwrap(),
            thread_id: target.thread_id.clone(),
            turn_id: target.turn_id.clone(),
            message: target.message.clone(),
            attachments: Some(vec![AttachmentId::new("file").unwrap()]),
            notices: None,
        }),
    )
    .await;
    send_raw(
        &mut writer,
        BuiltinCommand::Stop(control("stop-unknown", &target)),
    )
    .await;
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::RunnerWarning(warning)
        if warning.diagnostic.code.as_str() == "turn_not_running")
    );
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::TurnCompleted(end)
        if end.turn.turn_id == target.turn_id && end.state == TurnEndState::Stopped)
    );
    host.shutdown().await;
}

#[derive(Default)]
pub(super) struct HeldFiles {
    pub(super) entered: Notify,
}

pub(super) fn upload(thread: &str) -> BuiltinCommand {
    BuiltinCommand::AttachmentPut(AttachmentPut {
        command_id: CommandId::new("upload").unwrap(),
        thread_id: ThreadId::new(thread).unwrap(),
        attachment_id: AttachmentId::new("file").unwrap(),
        name: "file.txt".into(),
        media_type: "text/plain".into(),
        size_bytes: Count::ZERO,
        part_number: PositiveCount::ONE,
        part_count: PositiveCount::ONE,
        data: String::new(),
    })
}

#[async_trait]
impl FileReporter for HeldFiles {
    fn operations(&self) -> &dyn FileOperations {
        self
    }

    fn capabilities(&self) -> Vec<KnownCapability> {
        vec![KnownCapability::Attachments]
    }

    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        Ok(vec![FileReport::Unavailable(FilesUnavailable {
            root_id: request.roots[0].id.clone(),
        })])
    }
}

#[async_trait]
impl FileOperations for HeldFiles {
    async fn attachment_put(&self, _: AttachmentPut) -> Result<(), ServiceError> {
        self.entered.notify_one();
        pending().await
    }

    async fn attachments(
        &self,
        _: &ThreadId,
        _: &[AttachmentId],
    ) -> Result<Vec<runner_core::file_service::ResolvedAttachment>, ServiceError> {
        self.entered.notify_one();
        pending().await
    }
}

#[tokio::test]
async fn file_replies_send_while_a_report_save_is_pending() {
    use std::sync::atomic::Ordering;

    use runner_core::protocol::codec::Message;
    use runner_core::protocol::files::reads::FileRead;
    use runner_core::protocol::files::reports::{RefreshReport, ReportRefresh};
    use runner_core::protocol::ids::RootId;
    use runner_core::protocol::replies::Reply;

    let disk = Arc::new(PausedDisk::default());
    let host = Host::spawn(disk.clone(), Services::default());
    let (reader, mut writer) = begin_stdio(&host).await;
    disk.pause.store(true, Ordering::Release);
    let root_id = RootId::new("repo").unwrap();
    send_raw(
        &mut writer,
        BuiltinCommand::ReportRefresh(ReportRefresh {
            command_id: CommandId::new("scan").unwrap(),
            report: RefreshReport::Tree {
                root_id: root_id.clone(),
            },
        }),
    )
    .await;
    bounded(disk.entered.notified()).await;
    for id in ["first-read", "second-read"] {
        let command_id = CommandId::new(id).unwrap();
        send_raw(
            &mut writer,
            BuiltinCommand::FileRead(FileRead {
                command_id: command_id.clone(),
                root_id: root_id.clone(),
                path: "notes.txt".into(),
                max_bytes: Count::new(8).unwrap(),
            }),
        )
        .await;
        let reply =
            tokio::time::timeout(Duration::from_secs(2), crate::support::read(&*reader)).await;
        assert!(
            matches!(reply, Ok(Some(Message::Reply(Reply::FileRead(ref reply)))) if reply.command_id == command_id),
            "the scan save held {id}"
        );
    }
    disk.release.notify_one();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::FilesUnavailable(_)
    ));
    host.shutdown().await;
}

#[derive(Default)]
struct PausedDisk {
    disk: MemoryDisk,
    pause: std::sync::atomic::AtomicBool,
    entered: Notify,
    release: Notify,
}

#[async_trait]
impl runner_core::Disk for PausedDisk {
    async fn load(&self) -> Result<Option<Vec<u8>>, runner_core::DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), runner_core::DiskError> {
        if self.pause.swap(false, std::sync::atomic::Ordering::AcqRel) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        self.disk.save(bytes).await
    }
}
