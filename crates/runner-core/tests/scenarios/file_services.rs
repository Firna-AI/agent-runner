//! File commands on the negotiated runner connection.

use std::sync::{Arc, Mutex};

use runner_core::file_service::{
    CapturedFile, FileOperations, FileUpdate, FileUpdates, TreeCapture,
};
use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::files::reads::{FileEncoding, FileError, FileRead, FileReadOutcome};
use runner_core::protocol::files::reports::{
    EntryKind, RefreshReport, ReportRefresh, TreeChange, TreeEntry, TreeReport,
};
use runner_core::protocol::handshake::{Capability, KnownCapability};
use runner_core::protocol::ids::{CommandId, RootId};
use runner_core::protocol::replies::Reply;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::wire::Count;
use runner_core::{
    FileReport, FileReporter, MemoryDisk, ReportRequest, RootSettings, ServiceError, Services,
    async_trait,
};
use tokio::sync::mpsc;

use crate::support::{Host, begin_stdio, builtin, read, send_raw, send_wire, stats, welcome};

#[tokio::test]
async fn declined_report_refreshes_return_warnings_with_their_command_ids() {
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            files: Arc::new(OptionalReports),
            ..Services::default()
        },
        |settings| {
            settings.ports.enabled = true;
            settings.skills.enabled = true;
        },
    );
    let (reader, mut writer) = host.stdio_pipe();
    let Some(Message::Hello(hello)) = read(&*reader).await else {
        panic!("expected hello");
    };
    assert!(
        hello
            .capabilities
            .contains(&Capability::Known(KnownCapability::Skills))
    );
    let Message::Welcome(mut welcome) = welcome(&hello, 0) else {
        unreachable!();
    };
    welcome.capabilities.clear();
    send_wire(&mut writer, Message::Welcome(welcome)).await;
    while !matches!(builtin(&*reader).await, BuiltinEvent::RunnerReady) {}
    for (id, report) in [
        ("ports", RefreshReport::Ports),
        ("skills", RefreshReport::Skills),
    ] {
        send_raw(
            &mut writer,
            BuiltinCommand::ReportRefresh(ReportRefresh {
                command_id: CommandId::new(id).unwrap(),
                report,
            }),
        )
        .await;
    }
    send_raw(&mut writer, stats("after")).await;
    for id in ["ports", "skills"] {
        let event = builtin(&*reader).await;
        assert!(
            matches!(event, BuiltinEvent::RunnerWarning(ref warning)
            if warning.diagnostic.code.as_str() == "command_unavailable"
                && warning.command_id.as_ref().map(CommandId::as_str) == Some(id)),
            "{event:?}"
        );
    }
    host.shutdown().await;
}

struct OptionalReports;

#[async_trait]
impl FileReporter for OptionalReports {
    fn capabilities(&self) -> Vec<KnownCapability> {
        vec![KnownCapability::Ports, KnownCapability::Skills]
    }

    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        Services::default().files.report(request).await
    }
}

#[tokio::test]
async fn file_commands_reply_on_the_connection_without_numbering() {
    let host = Host::spawn(Arc::new(MemoryDisk::default()), Services::default());
    let (reader, mut writer) = begin_stdio(&host).await;
    let command_id = CommandId::new("read-1").unwrap();
    send_raw(
        &mut writer,
        BuiltinCommand::FileRead(FileRead {
            command_id: command_id.clone(),
            root_id: RootId::new("repo").unwrap(),
            path: "notes.txt".into(),
            max_bytes: Count::new(10).unwrap(),
        }),
    )
    .await;
    let response = read(&*reader).await;
    assert!(
        matches!(
            response,
            Some(Message::Reply(Reply::FileRead(ref reply)))
                if reply.command_id == command_id
                    && matches!(reply.result, FileReadOutcome::Failure { error: FileError::Unavailable { .. }, .. })
        ),
        "expected connection-local file_unavailable reply, got {response:?}"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn root_updates_publish_content_invalidations_at_the_next_revision() {
    let root_id = RootId::new("repo").unwrap();
    let (updates, source) = mpsc::unbounded_channel();
    let files = TestWatch(Mutex::new(Some(source)));
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            files: Arc::new(files),
            ..Services::default()
        },
    );
    let (reader, _writer) = begin_stdio(&host).await;
    updates
        .send(FileUpdate::Root {
            root_id: root_id.clone(),
            paths: Some(vec!["directory".into(), "ignored.txt".into()]),
        })
        .unwrap_or_else(|_| panic!("runner dropped its file update source"));
    let next = read(&*reader).await;
    assert!(
        matches!(next, Some(Message::Event(ref envelope)) if matches!(
            &envelope.event,
            Event::Builtin(BuiltinEvent::FilesChanged(delta)) if delta.root_id == root_id
                && delta.revision.get() == 2
                && delta.changes == vec![
                    TreeChange::Upsert { entry: test_directory() },
                    TreeChange::Upsert { entry: test_entry() },
                    TreeChange::Remove { path: "ignored.txt".into(), display_path: None },
                ]
        )),
        "expected a tree delta with both invalidations, got {next:?}"
    );
    host.shutdown().await;
}

struct TestWatch(Mutex<Option<mpsc::UnboundedReceiver<FileUpdate>>>);

struct WatchUpdates(mpsc::UnboundedReceiver<FileUpdate>);

#[async_trait]
impl FileUpdates for WatchUpdates {
    async fn next(&mut self) -> Option<FileUpdate> {
        self.0.recv().await
    }
}

#[async_trait]
impl FileOperations for TestWatch {
    fn updates(&self) -> Option<Box<dyn FileUpdates>> {
        self.0
            .lock()
            .unwrap()
            .take()
            .map(|updates| Box::new(WatchUpdates(updates)) as Box<dyn FileUpdates>)
    }
}

#[async_trait]
impl FileReporter for TestWatch {
    fn operations(&self) -> &dyn FileOperations {
        self
    }

    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        Ok(vec![FileReport::Tree {
            root_id: request.roots[0].id.clone(),
            capture: TreeCapture {
                report: TreeReport {
                    entries: vec![test_directory(), test_entry()],
                    omitted_entry_count: Count::ZERO,
                },
                fingerprints: Default::default(),
                old_blobs: Default::default(),
            },
        }])
    }
}

fn test_entry() -> TreeEntry {
    TreeEntry {
        path: "directory/notes.txt".into(),
        name: "notes.txt".into(),
        display_path: None,
        kind: EntryKind::File,
        change: None,
    }
}

fn test_directory() -> TreeEntry {
    TreeEntry {
        path: "directory".into(),
        name: "directory".into(),
        display_path: None,
        kind: EntryKind::Directory,
        change: None,
    }
}

#[tokio::test]
async fn binary_file_replies_redact_exact_secret_bytes() {
    let services = Services {
        files: Arc::new(BinaryFiles),
        ..Services::default()
    };
    services
        .filter
        .register_secret(&SensitiveString::new("masked-fixture"))
        .unwrap();
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let (reader, mut writer) = begin_stdio(&host).await;
    send_raw(
        &mut writer,
        BuiltinCommand::FileRead(FileRead {
            command_id: CommandId::new("read-binary").unwrap(),
            root_id: RootId::new("repo").unwrap(),
            path: "binary.dat".into(),
            max_bytes: Count::new(32).unwrap(),
        }),
    )
    .await;
    let response = read(&*reader).await;
    assert!(
        matches!(response, Some(Message::Reply(Reply::FileRead(ref reply))) if matches!(
            &reply.result, FileReadOutcome::Success { file, .. } if file.encoding == FileEncoding::Base64
                && file.content == "AFtyZWRhY3RlZF3/" && file.size_bytes.get() == 16
        )),
        "expected Base64 of redacted mixed bytes, got {response:?}"
    );
    host.shutdown().await;
}

struct BinaryFiles;

#[async_trait]
impl FileReporter for BinaryFiles {
    fn operations(&self) -> &dyn FileOperations {
        self
    }

    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        Ok(vec![FileReport::Tree {
            root_id: request.roots[0].id.clone(),
            capture: TreeCapture {
                report: TreeReport {
                    entries: Vec::new(),
                    omitted_entry_count: Count::ZERO,
                },
                fingerprints: Default::default(),
                old_blobs: Default::default(),
            },
        }])
    }
}

#[async_trait]
impl FileOperations for BinaryFiles {
    async fn read(&self, _: &RootSettings, request: &FileRead) -> Result<CapturedFile, FileError> {
        Ok(CapturedFile {
            path: request.path.clone(),
            media_type: "application/octet-stream".into(),
            bytes: b"\0masked-fixture\xff".to_vec(),
        })
    }
}
