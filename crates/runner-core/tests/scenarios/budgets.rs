//! Receiver limits on reports after credential masking.

use std::sync::Arc;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::files::reports::{ChangeKind, ChangedFile, TurnChangedFile};
use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::ids::RootId;
use runner_core::protocol::optional_reports::{ListeningPort, Skill};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turn_events::TurnContext;
use runner_core::protocol::wire::Count;
use runner_core::{
    AgentEvent, FileCheckpoint, FileReport, FileReporter, MemoryDisk, ReportRequest, RootSettings,
    ServiceError, Services, TurnFiles, async_trait,
};
use runner_receiver::{MemoryStore, Received, StoredEvent};

use crate::support::{Host, ScriptedDriver, TOKEN, bounded, event, ready, send, turn};

struct Checkpoint(Vec<TurnChangedFile>);

#[async_trait]
impl FileReporter for Checkpoint {
    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        Services::default().files.report(request).await
    }

    async fn checkpoint(
        &self,
        _: &[RootSettings],
        _: &TurnContext,
    ) -> Result<Option<Box<dyn FileCheckpoint>>, ServiceError> {
        Ok(Some(Box::new(Self(self.0.clone()))))
    }
}

#[async_trait]
impl FileCheckpoint for Checkpoint {
    async fn changes(self: Box<Self>) -> Result<TurnFiles, ServiceError> {
        Ok(TurnFiles {
            files: self.0,
            omitted_file_count: Count::new(3).unwrap(),
        })
    }
}

async fn turn_files_are_bounded(paths: Vec<String>, expected: &[String], omitted: u64) {
    let (driver, mut starts) = ScriptedDriver::new();
    let files = paths
        .iter()
        .enumerate()
        .map(|(index, path)| TurnChangedFile {
            root_id: RootId::new("repo").unwrap(),
            file: ChangedFile {
                path: path.clone(),
                display_path: None,
                previous_path: None,
                previous_display_path: None,
                change: ChangeKind::Modified,
                added: Count::new(index as u64 + 1).unwrap(),
                removed: Count::ZERO,
            },
        })
        .collect();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            files: Arc::new(Checkpoint(files)),
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "file-budget"))),
    )
    .await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    agent.event(AgentEvent::Idle);
    let end = report_event(&mut backend).await;
    assert!(
        matches!(&end, BuiltinEvent::TurnCompleted(_)),
        "expected a turn end"
    );
    let BuiltinEvent::TurnCompleted(end) = end else {
        unreachable!()
    };
    assert_eq!(
        end.files
            .iter()
            .map(|file| file.file.path.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(end.files[0].file.added.get(), 1);
    assert_eq!(end.omitted_file_count.get(), omitted);
    assert!(end.files_unavailable.is_none());
    host.shutdown().await;
}

#[tokio::test]
async fn turn_file_budget_counts_masked_display_paths_and_keeps_whole_entries() {
    let paths = ["first", "second"].map(|path| format!("{}{TOKEN}/{path}", "q".repeat(107_000)));
    turn_files_are_bounded(paths.to_vec(), &paths[..1], 4).await;
}

#[tokio::test]
async fn turn_file_budget_keeps_the_first_copy_of_at_most_two_hundred_unique_paths() {
    let unique: Vec<_> = (0..201).map(|index| format!("file-{index}")).collect();
    let mut captured = unique.clone();
    captured.insert(1, unique[0].clone());
    turn_files_are_bounded(captured, &unique[..200], 4).await;
}

struct OptionalReport(KnownCapability);

#[async_trait]
impl FileReporter for OptionalReport {
    fn capabilities(&self) -> Vec<KnownCapability> {
        vec![self.0]
    }

    async fn report(&self, _: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        let report = if self.0 == KnownCapability::Skills {
            FileReport::Skills {
                claude: (0..=200)
                    .rev()
                    .map(|index| Skill {
                        name: format!("skill-{index:03}"),
                        description: "~".repeat(if index == 0 { 500 } else { 300 }),
                        manual_only: None,
                    })
                    .chain([Skill {
                        name: "skill-001".to_owned(),
                        description: "later Claude copy".to_owned(),
                        manual_only: None,
                    }])
                    .collect(),
                codex: [
                    ("é", None),
                    ("a", Some(true)),
                    ("Z", None),
                    ("a", None),
                    ("skill-001", None),
                ]
                .map(|(name, manual_only)| Skill {
                    name: name.to_owned(),
                    description: String::new(),
                    manual_only,
                })
                .into(),
            }
        } else {
            FileReport::Ports(
                (3000..3065)
                    .rev()
                    .map(|port| ListeningPort {
                        port,
                        name: (port <= 3001).then(|| "~".repeat(40_000)),
                        folder: None,
                    })
                    .chain([ListeningPort {
                        port: 3000,
                        name: Some("later port label".to_owned()),
                        folder: None,
                    }])
                    .collect(),
            )
        };
        Ok(vec![report])
    }
}

async fn optional_report(capability: KnownCapability) -> BuiltinEvent {
    let services = Services {
        files: Arc::new(OptionalReport(capability)),
        ..Services::default()
    };
    services
        .filter
        .register_secret(&SensitiveString::new("~"))
        .unwrap();
    let host = Host::configured(Arc::new(MemoryDisk::default()), services, |settings| {
        settings.ports.enabled = true;
        settings.skills.enabled = true;
    });
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    let report = report_event(&mut backend).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::RunnerReady
    ));
    host.shutdown().await;
    report
}

async fn report_event(backend: &mut runner_receiver::Receiver) -> BuiltinEvent {
    let delivery = bounded(backend.next()).await;
    assert!(
        matches!(&delivery, Some(Ok(Received::Event(_)))),
        "receiver refused the event"
    );
    let Some(Ok(Received::Event(delivery))) = delivery else {
        unreachable!()
    };
    let StoredEvent::Builtin(event) = delivery.event else {
        panic!("expected built-in event")
    };
    event.event
}

#[tokio::test]
async fn masked_skill_descriptions_over_the_length_or_report_budget_are_empty() {
    let BuiltinEvent::SkillsUpdated(report) = optional_report(KnownCapability::Skills).await else {
        panic!("expected skills.updated");
    };
    assert_eq!(
        report
            .claude
            .iter()
            .map(|skill| skill.name.clone())
            .collect::<Vec<_>>(),
        (0..200)
            .map(|index| format!("skill-{index:03}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        report
            .codex
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        ["Z", "a", "skill-001", "é"]
    );
    assert_eq!(report.codex[1].manual_only, Some(true));
    assert_eq!(report.claude[0].description, "");
    assert_eq!(report.claude[1].description, "[redacted]".repeat(300));
    assert_eq!(report.claude[199].description, "");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn masked_port_labels_over_the_report_budget_become_null() {
    let BuiltinEvent::PortsUpdated(report) = optional_report(KnownCapability::Ports).await else {
        panic!("expected ports.updated");
    };
    assert_eq!(
        report
            .ports
            .iter()
            .map(|port| port.port)
            .collect::<Vec<_>>(),
        (3000..3064).collect::<Vec<_>>()
    );
    assert_eq!(
        report.ports[0].name.as_deref(),
        Some("[redacted]".repeat(40_000).as_str())
    );
    assert_eq!(report.ports[1].name, None);
}
