//! Track one repair episode per report kind and root in a stream.

use std::collections::BTreeMap;

use runner_protocol::events::BuiltinEvent;
use runner_protocol::files::reports::{FileSnapshot, RefreshReport, ReportRefresh, SnapshotReport};
use runner_protocol::ids::{CommandId, RootId, StreamId};
use runner_protocol::refusals::RefusalReason;
use runner_protocol::wire::PositiveCount;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::StoreError;
use crate::event_hints::{ReportHint, ReportSource};
use crate::report_parts::ReportParts;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Reports {
    roots: BTreeMap<RootId, RootReports>,
    ports: Option<Repair>,
    skills: Option<Repair>,
}

#[derive(Default, Serialize, Deserialize)]
struct RootReports {
    tree: FileReport,
    changes: FileReport,
}

#[derive(Default, Serialize, Deserialize)]
struct FileReport {
    parts: ReportParts,
    repair: Option<Repair>,
}

#[derive(Serialize, Deserialize)]
struct Repair {
    command: ReportRefresh,
    failed: bool,
}

impl Reports {
    pub(crate) fn pending(&self) -> Vec<ReportRefresh> {
        self.roots
            .values()
            .flat_map(|root| [&root.tree.repair, &root.changes.repair])
            .chain([&self.ports, &self.skills])
            .filter_map(Option::as_ref)
            .filter(|repair| !repair.failed)
            .map(|repair| repair.command.clone())
            .collect()
    }

    pub(crate) fn accept(&mut self, event: &BuiltinEvent) -> Result<(), RefusalReason> {
        match event {
            BuiltinEvent::FileSnapshot(snapshot) => {
                let root = self.roots.entry(snapshot.part.root_id.clone()).or_default();
                match snapshot.report {
                    SnapshotReport::Tree(_) => root.tree.accept_snapshot(snapshot),
                    SnapshotReport::Changes(_) => root.changes.accept_snapshot(snapshot),
                }?;
            }
            BuiltinEvent::FilesChanged(delta) => {
                let root = self.roots.entry(delta.root_id.clone()).or_default();
                root.tree.parts.accept_delta(delta)?;
            }
            BuiltinEvent::PortsUpdated(report) => {
                Repair::complete(&mut self.ports, report.refresh_command_id.as_ref())
            }
            BuiltinEvent::SkillsUpdated(report) => {
                Repair::complete(&mut self.skills, report.refresh_command_id.as_ref())
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn refuse(
        &mut self,
        hint: Option<ReportHint>,
        stream: &StreamId,
        number: PositiveCount,
    ) -> Result<(Option<ReportRefresh>, bool), StoreError> {
        let Some(ReportHint {
            target,
            source,
            refresh_command_id,
        }) = hint
        else {
            return Ok((None, false));
        };
        let namespace = Uuid::new_v5(&Uuid::NAMESPACE_OID, stream.as_str().as_bytes());
        let id = Uuid::new_v5(&namespace, &number.get().to_be_bytes());
        let command_id = CommandId::new(format!("report-refresh-{id}")).or(Err(StoreError))?;
        let command = ReportRefresh {
            command_id,
            report: target,
        };
        let outcome = match &command.report {
            RefreshReport::Tree { root_id } => self
                .roots
                .entry(root_id.clone())
                .or_default()
                .tree
                .refuse(command, source, refresh_command_id.as_ref()),
            RefreshReport::Changes { root_id } => self
                .roots
                .entry(root_id.clone())
                .or_default()
                .changes
                .refuse(command, source, refresh_command_id.as_ref()),
            RefreshReport::Ports => {
                Repair::refuse(&mut self.ports, command, refresh_command_id.as_ref())
            }
            RefreshReport::Skills => {
                Repair::refuse(&mut self.skills, command, refresh_command_id.as_ref())
            }
        };
        Ok(outcome)
    }
}

impl FileReport {
    fn accept_snapshot(&mut self, snapshot: &FileSnapshot) -> Result<(), RefusalReason> {
        if self.parts.accept_snapshot(snapshot)? {
            Repair::complete(&mut self.repair, snapshot.refresh_command_id.as_ref());
        }
        Ok(())
    }

    fn refuse(
        &mut self,
        command: ReportRefresh,
        source: ReportSource,
        request: Option<&CommandId>,
    ) -> (Option<ReportRefresh>, bool) {
        if let ReportSource::Snapshot(revision) = source {
            self.parts.discard(revision);
        }
        Repair::refuse(&mut self.repair, command, request)
    }
}

impl Repair {
    fn complete(slot: &mut Option<Self>, request: Option<&CommandId>) {
        if slot.as_ref().is_some_and(|repair| repair.matches(request)) {
            *slot = None;
        }
    }

    fn refuse(
        slot: &mut Option<Self>,
        command: ReportRefresh,
        request: Option<&CommandId>,
    ) -> (Option<ReportRefresh>, bool) {
        let Some(repair) = slot else {
            *slot = Some(Self {
                command: command.clone(),
                failed: false,
            });
            return (Some(command), false);
        };
        if repair.failed || !repair.matches(request) {
            return (None, false);
        }
        repair.failed = true;
        (None, true)
    }

    fn matches(&self, request: Option<&CommandId>) -> bool {
        request == Some(&self.command.command_id)
    }
}
