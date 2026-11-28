//! An idle update waits for file commands to finish.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use runner_core::file_service::{CapturedFile, FileOperations};
use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::files::AttachmentPut;
use runner_core::protocol::files::reads::{FileError, FileRead};
use runner_core::protocol::files::reports::FilesUnavailable;
use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::ids::{AttachmentId, CommandId, RootId, ThreadId};
use runner_core::protocol::replies::Reply;
use runner_core::protocol::wire::{Count, PositiveCount};
use runner_core::transport::error::Error as TransportError;
use runner_core::transport::{Frame, Transport, stdio};
use runner_core::{
    FileReport, FileReporter, MemoryDisk, ReportRequest, RootSettings, ServiceError, Services,
    async_trait,
};
use runner_receiver::{MemoryStore, Received, Receiver};
use tokio::io::{duplex, split};
use tokio::sync::{Notify, Semaphore, mpsc};

use crate::support::{Policy, bounded, ready, send};

use super::{ObservedUpdater, timer, with_clock};

#[tokio::test]
async fn pending_attachment_upload_prevents_idle_swap() {
    idle_waits_for(BuiltinCommand::AttachmentPut(AttachmentPut {
        command_id: CommandId::new("upload").unwrap(),
        thread_id: ThreadId::new("thread").unwrap(),
        attachment_id: AttachmentId::new("file").unwrap(),
        name: "file.txt".into(),
        media_type: "text/plain".into(),
        size_bytes: Count::ZERO,
        part_number: PositiveCount::ONE,
        part_count: PositiveCount::ONE,
        data: String::new(),
    }))
    .await;
}

#[tokio::test]
async fn pending_file_read_prevents_idle_swap() {
    idle_waits_for(read_command()).await;
}

#[tokio::test]
async fn pending_reply_send_prevents_idle_swap() {
    let (clock, mut timers) = mpsc::unbounded_channel();
    let (calls, _observed) = mpsc::unbounded_channel();
    let host = with_clock(
        Arc::new(MemoryDisk::default()),
        Services {
            updater: Arc::new(ObservedUpdater {
                trial: false,
                calls,
                finished_check: Semaphore::new(0),
                checks: AtomicUsize::new(0),
            }),
            ..Services::default()
        },
        clock,
        |_| {},
    );
    let (runner, backend) = duplex(65_536);
    let (input, output) = split(runner);
    let held = Arc::new(HeldReply::default());
    host.attach(
        Box::new(ReplyTransport {
            transport: stdio::attach(input, output),
            held: held.clone(),
        }),
        false,
    );
    let (input, output) = split(backend);
    let mut backend = bounded(Receiver::accept(
        stdio::attach(input, output),
        None,
        Arc::new(MemoryStore::default()),
        &Policy,
    ))
    .await
    .unwrap();
    ready(&mut backend).await;
    let mut idle = timer(&mut timers, 120).await;
    send(&backend, read_command()).await;
    bounded(held.entered.notified()).await;
    bounded(idle.closed()).await;
    assert!(
        std::iter::from_fn(|| timers.try_recv().ok()).all(|timer| timer.seconds != 120),
        "recorded idle time before sending the file reply"
    );

    held.release.notify_one();
    assert!(matches!(
        bounded(backend.next()).await,
        Some(Ok(Received::Reply(Reply::FileRead(_))))
    ));
    let _idle = timer(&mut timers, 120).await;
    host.shutdown().await;
}

fn read_command() -> BuiltinCommand {
    BuiltinCommand::FileRead(FileRead {
        command_id: CommandId::new("read").unwrap(),
        root_id: RootId::new("repo").unwrap(),
        path: "file.txt".into(),
        max_bytes: Count::new(16).unwrap(),
    })
}

#[derive(Default)]
struct HeldReply {
    entered: Notify,
    release: Notify,
}

struct ReplyTransport {
    transport: Box<dyn Transport>,
    held: Arc<HeldReply>,
}

#[async_trait]
impl Transport for ReplyTransport {
    async fn send(&self, message: &Message) -> Result<(), TransportError> {
        if matches!(message, Message::Reply(_)) {
            self.held.entered.notify_one();
            self.held.release.notified().await;
        }
        self.transport.send(message).await
    }

    async fn receive(&self) -> Result<Option<Frame>, TransportError> {
        self.transport.receive().await
    }
}

async fn idle_waits_for(command: BuiltinCommand) {
    let (clock, mut timers) = mpsc::unbounded_channel();
    let (calls, _observed) = mpsc::unbounded_channel();
    let files = Arc::new(HeldFiles::default());
    let host = with_clock(
        Arc::new(MemoryDisk::default()),
        Services {
            files: files.clone(),
            updater: Arc::new(ObservedUpdater {
                trial: false,
                calls,
                finished_check: Semaphore::new(0),
                checks: AtomicUsize::new(0),
            }),
            ..Services::default()
        },
        clock,
        |settings| settings.files.context_folder = true,
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let mut idle = timer(&mut timers, 120).await;

    send(&backend, command).await;
    bounded(files.entered.notified()).await;
    bounded(idle.closed()).await;
    assert!(
        std::iter::from_fn(|| timers.try_recv().ok()).all(|timer| timer.seconds != 120),
        "recorded idle time while the file command was in flight"
    );

    files.release.notify_one();
    let _idle = timer(&mut timers, 120).await;
    host.shutdown().await;
}

#[derive(Default)]
struct HeldFiles {
    entered: Notify,
    release: Notify,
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
        self.release.notified().await;
        Ok(())
    }

    async fn read(&self, _: &RootSettings, _: &FileRead) -> Result<CapturedFile, FileError> {
        self.entered.notify_one();
        self.release.notified().await;
        Err(FileError::Unavailable {
            message: "File unavailable".into(),
        })
    }
}
