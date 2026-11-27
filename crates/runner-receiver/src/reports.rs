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
    cause_revision: Option<PositiveCount>,
    replacement_revision: Option<PositiveCount>,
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
            BuiltinEvent::PortsUpdated(_) => self.ports = None,
            BuiltinEvent::SkillsUpdated(_) => self.skills = None,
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
        let Some(ReportHint { target, source }) = hint else {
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
                .refuse(command, source),
            RefreshReport::Changes { root_id } => self
                .roots
                .entry(root_id.clone())
                .or_default()
                .changes
                .refuse(command, source),
            RefreshReport::Ports => Repair::refuse(&mut self.ports, command, &source, None),
            RefreshReport::Skills => Repair::refuse(&mut self.skills, command, &source, None),
        };
        Ok(outcome)
    }
}

impl FileReport {
    fn accept_snapshot(&mut self, snapshot: &FileSnapshot) -> Result<(), RefusalReason> {
        let complete = self.parts.accept_snapshot(snapshot)?;
        if let Some(repair) = &mut self.repair {
            if snapshot.part.part_number == PositiveCount::ONE {
                repair.replacement_revision = Some(snapshot.part.revision);
            }
            if complete && repair.replacement_revision == Some(snapshot.part.revision) {
                self.repair = None;
            }
        }
        Ok(())
    }

    fn refuse(
        &mut self,
        command: ReportRefresh,
        source: ReportSource,
    ) -> (Option<ReportRefresh>, bool) {
        let revision = match source {
            ReportSource::Snapshot { revision, .. } | ReportSource::Delta(revision) => revision,
            ReportSource::Optional => None,
        };
        let cause = std::cmp::max(self.parts.latest(), revision);
        let outcome = Repair::refuse(&mut self.repair, command, &source, cause);
        if matches!(source, ReportSource::Snapshot { .. }) {
            self.parts.discard(revision);
        }
        outcome
    }
}

impl Repair {
    fn refuse(
        slot: &mut Option<Self>,
        command: ReportRefresh,
        source: &ReportSource,
        cause_revision: Option<PositiveCount>,
    ) -> (Option<ReportRefresh>, bool) {
        let Some(repair) = slot else {
            *slot = Some(Self {
                command: command.clone(),
                cause_revision,
                replacement_revision: None,
                failed: false,
            });
            return (Some(command), false);
        };
        if repair.failed || !repair.is_replacement(source) {
            return (None, false);
        }
        repair.failed = true;
        (None, true)
    }

    fn is_replacement(&self, source: &ReportSource) -> bool {
        match *source {
            ReportSource::Delta(_) => false,
            ReportSource::Optional => true,
            ReportSource::Snapshot {
                revision,
                part_number,
            } => {
                let old_tail = part_number.is_some_and(|part| part > PositiveCount::ONE)
                    && revision
                        .zip(self.cause_revision)
                        .is_some_and(|(revision, cause)| revision <= cause)
                    && self.replacement_revision != revision;
                !old_tail
            }
        }
    }
}
