//! Startup reports, refresh correlation, and ordered extension callbacks.

use std::sync::Arc;

use runner_core::file_service::TreeCapture;
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::extensions::{
    ExtensionCommand, ExtensionEvent, ExtensionName, ExtensionType,
};
use runner_core::protocol::files::reports::{
    EntryKind, RefreshReport, ReportRefresh, SnapshotReport, TreeEntry, TreeReport,
};
use runner_core::protocol::handshake::{Capability, KnownCapability};
use runner_core::protocol::ids::CommandId;
use runner_core::protocol::sensitive::{JsonObject, SensitiveString};
use runner_core::protocol::wire::{Count, PositiveCount};
use runner_core::{
    ExtensionStart, FileReport, FileReporter, MemoryDisk, ReportRequest, Reporter, ServiceError,
    Services, async_trait,
};
use runner_receiver::{MemoryStore, Received, Receiver, StoredEvent};

use crate::support::{Host, bounded, event, ready, send, turn};

struct Capture;

#[async_trait]
impl FileReporter for Capture {
    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        if matches!(request.kind.target(), Some(RefreshReport::Changes { .. })) {
            return Err(ServiceError);
        }
        Ok(request
            .roots
            .iter()
            .map(|root| FileReport::Tree {
                root_id: root.id.clone(),
                capture: TreeCapture {
                    report: TreeReport {
                        entries: if request.kind.target().is_some() {
                            ["one", "two"]
                                .map(|suffix| {
                                    let name = format!("{}{suffix}", "~".repeat(9_100));
                                    TreeEntry {
                                        path: name.clone(),
                                        display_path: None,
                                        name,
                                        kind: EntryKind::File,
                                        change: None,
                                    }
                                })
                                .into()
                        } else {
                            Vec::new()
                        },
                        omitted_entry_count: Count::ZERO,
                    },
                    fingerprints: Default::default(),
                    old_blobs: Default::default(),
                },
            })
            .collect())
    }
}

#[tokio::test]
async fn refresh_splits_masked_file_parts_with_one_revision_and_command_id() {
    let services = Services {
        files: Arc::new(Capture),
        ..Services::default()
    };
    services
        .filter
        .register_secret(&SensitiveString::new("~"))
        .unwrap();
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    let BuiltinEvent::FileSnapshot(initial) = event(&mut backend).await else {
        panic!("expected initial file report");
    };
    assert_eq!(initial.part.revision, PositiveCount::ONE);
    assert!(initial.refresh_command_id.is_none());
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::RunnerReady
    ));

    let command_id = CommandId::new("refresh-test").unwrap();
    send(
        &backend,
        BuiltinCommand::ReportRefresh(ReportRefresh {
            command_id: command_id.clone(),
            report: RefreshReport::Tree {
                root_id: initial.part.root_id,
            },
        }),
    )
    .await;
    for (number, suffix) in [(1, "one"), (2, "two")] {
        let part = event(&mut backend).await;
        assert!(matches!(&part, BuiltinEvent::FileSnapshot(_)), "{part:?}");
        let BuiltinEvent::FileSnapshot(part) = part else {
            unreachable!()
        };
        assert_eq!(part.part.revision.get(), 2);
        assert_eq!(part.part.part_number.get(), number);
        assert_eq!(part.part.part_count.get(), 2);
        assert_eq!(part.refresh_command_id.as_ref(), Some(&command_id));
        let SnapshotReport::Tree(report) = part.report else {
            panic!("expected tree")
        };
        assert_eq!(report.entries.len(), 1);
        let expected = format!("{}{suffix}", "[redacted]".repeat(9_100));
        assert_eq!(
            report.entries[0].display_path.as_deref(),
            Some(expected.as_str())
        );
    }
    host.shutdown().await;
}

#[tokio::test]
async fn a_failed_refresh_includes_its_command_id_in_the_warning() {
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            files: Arc::new(Capture),
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let command_id = CommandId::new("failed-refresh").unwrap();
    send(
        &backend,
        BuiltinCommand::ReportRefresh(ReportRefresh {
            command_id: command_id.clone(),
            report: RefreshReport::Changes {
                root_id: backend.hello().roots[0].clone(),
            },
        }),
    )
    .await;
    let warning = event(&mut backend).await;
    assert!(
        matches!(&warning, BuiltinEvent::RunnerWarning(warning)
        if warning.diagnostic.code.as_str() == "service_failed" && warning.command_id.as_ref() == Some(&command_id)),
        "{warning:?}"
    );
    host.shutdown().await;
}

pub(super) struct Extension;

#[async_trait]
impl Reporter for Extension {
    fn name(&self) -> ExtensionName {
        ExtensionName::new("sample").unwrap()
    }

    async fn report(&self) -> Result<Vec<ExtensionEvent>, ServiceError> {
        Ok(vec![extension_event("ext.sample.initial")])
    }

    async fn command(
        &self,
        command: ExtensionCommand,
    ) -> Result<Vec<ExtensionEvent>, ServiceError> {
        Ok(vec![extension_event(command.message_type.as_str())])
    }

    async fn agent_start(
        &self,
        start: &ExtensionStart,
    ) -> Result<Vec<ExtensionEvent>, ServiceError> {
        assert_eq!(start.turn.thread_id.as_str(), "thread");
        Ok(vec![extension_event("ext.sample.agent.start")])
    }
}

fn extension_event(name: &str) -> ExtensionEvent {
    ExtensionEvent::new(ExtensionType::new(name).unwrap(), JsonObject::default()).unwrap()
}

async fn read_extension(backend: &mut Receiver, expected: &str) {
    let Some(Ok(Received::Event(delivery))) = bounded(backend.next()).await else {
        panic!("expected an extension event");
    };
    assert!(
        matches!(delivery.event, StoredEvent::Extension(event) if event.event.message_type.as_str() == expected)
    );
}

#[tokio::test]
async fn negotiated_extension_handles_ordered_commands_and_the_agent_start_hook() {
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            extensions: vec![Arc::new(Extension)],
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    assert_eq!(backend.welcome().extensions[0].as_str(), "sample");
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::FilesUnavailable(_)
    ));
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    read_extension(&mut backend, "ext.sample.initial").await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::RunnerReady
    ));

    for kind in ["ext.sample.one", "ext.sample.two"] {
        let command = ExtensionCommand::new(
            ExtensionType::new(kind).unwrap(),
            CommandId::new(kind).unwrap(),
            JsonObject::default(),
        )
        .unwrap();
        bounded(backend.commands().send(Command::Extension(command)))
            .await
            .unwrap();
    }
    read_extension(&mut backend, "ext.sample.one").await;
    read_extension(&mut backend, "ext.sample.two").await;

    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "extension"))),
    )
    .await;
    read_extension(&mut backend, "ext.sample.agent.start").await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    let mut streamed = String::new();
    loop {
        match event(&mut backend).await {
            BuiltinEvent::AssistantDelta(delta) => streamed.push_str(&delta.text),
            BuiltinEvent::AssistantCompleted(reply) => {
                assert_eq!(reply.text, "first input");
                assert_eq!(streamed, reply.text);
                break;
            }
            _ => panic!("expected the fake agent reply"),
        }
    }
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnCompleted(_)
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn default_services_complete_their_initial_reports() {
    let host = Host::spawn(Arc::new(MemoryDisk::default()), Services::default());
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    assert_eq!(
        backend.hello().capabilities,
        [Capability::Known(KnownCapability::MessageNotices)]
    );
    host.shutdown().await;
}
