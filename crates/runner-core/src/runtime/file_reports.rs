//! Append filtered file captures with revisions and request correlation.

use std::slice;
use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::files::reports::{FilesChanged, RefreshReport, ReportRefresh, SnapshotReport};
use runner_protocol::handshake::KnownCapability;
use runner_protocol::ids::{CommandId, RootId};
use runner_protocol::optional_reports::{PortsUpdated, SkillsUpdated};
use runner_protocol::wire::{Count, PositiveCount};

use crate::error::Error;
use crate::file_service::ReportKind;
use crate::link::Negotiated;
use crate::services::{FileReport, ReportRequest};
use crate::state::Change;

use super::Shared;
use super::file_updates::{FileHistory, tree_delta};

enum Report {
    Snapshot(RootId, SnapshotReport),
    Delta(FilesChanged, bool, SnapshotReport),
    Event(Event),
}

#[derive(Clone, Copy)]
enum Capture<'a> {
    Full,
    Refresh(&'a ReportRefresh),
    Optional(&'a RefreshReport),
    Watch(Option<&'a [String]>),
}

impl Shared {
    pub(super) async fn file_reports(
        &self,
        negotiated: Arc<Negotiated>,
        refresh: Option<&ReportRefresh>,
        history: &mut FileHistory,
    ) -> Result<(), Error> {
        self.capture_reports(
            negotiated,
            &self.settings.roots,
            refresh.map_or(Capture::Full, Capture::Refresh),
            history,
        )
        .await
    }

    pub(super) async fn watch_report(
        &self,
        negotiated: Arc<Negotiated>,
        history: &mut FileHistory,
        id: &RootId,
        paths: Option<&[String]>,
    ) -> Result<(), Error> {
        let Some(root) = self.settings.roots.iter().find(|root| &root.id == id) else {
            return Ok(());
        };
        self.capture_reports(
            negotiated,
            slice::from_ref(root),
            Capture::Watch(paths),
            history,
        )
        .await
    }

    pub(super) async fn optional_report(
        &self,
        negotiated: Arc<Negotiated>,
        history: &mut FileHistory,
        kind: &RefreshReport,
    ) -> Result<(), Error> {
        self.capture_reports(
            negotiated,
            &self.settings.roots,
            Capture::Optional(kind),
            history,
        )
        .await
    }

    async fn capture_reports(
        &self,
        negotiated: Arc<Negotiated>,
        roots: &[crate::settings::RootSettings],
        capture: Capture<'_>,
        history: &mut FileHistory,
    ) -> Result<(), Error> {
        let (kind, id) = match capture {
            Capture::Refresh(request) => (
                ReportKind::Refresh(&request.report),
                Some(request.command_id.clone()),
            ),
            Capture::Optional(kind) => (ReportKind::Optional(kind), None),
            Capture::Full => (ReportKind::Full, None),
            Capture::Watch(_) => (ReportKind::Watch, None),
        };
        if kind
            .target()
            .is_some_and(|target| !allows_report(target, &negotiated))
        {
            return Ok(());
        }
        let request = ReportRequest {
            roots,
            kind,
            capabilities: &negotiated.capabilities,
        };
        let reports = match self.services.files.report(request).await {
            Ok(reports) => reports,
            Err(_) => return self.service_warning(id).await,
        };
        let mut prepared = Vec::new();
        for report in reports {
            self.prepare_report(
                history,
                &negotiated,
                capture,
                id.clone(),
                report,
                &mut prepared,
            )?;
        }
        if prepared.is_empty() {
            return Ok(());
        }
        let at = self.services.clock.now()?;
        let skipped_trees = self
            .journal
            .edit(move |state| {
                if state.stream_id != negotiated.stream || (id.is_none() && !negotiated.open()) {
                    return Ok(Change::Skip(Vec::new()));
                }
                let mut skipped_trees = Vec::new();
                for report in prepared {
                    let (root, snapshot) = match report {
                        Report::Snapshot(root, snapshot) => (root, snapshot),
                        Report::Delta(delta, single, fallback) => {
                            let root = delta.root_id.clone();
                            if state.append_tree_delta(delta, single, at)? {
                                continue;
                            }
                            (root, fallback)
                        }
                        Report::Event(event) => {
                            state.append(event, at)?;
                            continue;
                        }
                    };
                    let tree = matches!(snapshot, SnapshotReport::Tree(_));
                    if !state.append_snapshot(root.clone(), snapshot, id.clone(), at)? && tree {
                        skipped_trees.push(root);
                    }
                }
                Ok(Change::Save(skipped_trees))
            })
            .await?;
        for root in skipped_trees {
            history.trees.remove(&root);
        }
        Ok(())
    }

    fn prepare_report(
        &self,
        history: &mut FileHistory,
        negotiated: &Negotiated,
        capture: Capture<'_>,
        id: Option<CommandId>,
        report: FileReport,
        prepared: &mut Vec<Report>,
    ) -> Result<(), Error> {
        let event = match report {
            FileReport::Tree {
                root_id,
                capture: tree,
            } => {
                let delta = match (capture, history.trees.get(&root_id)) {
                    (Capture::Watch(Some(paths)), Some(before)) => Some((
                        tree_delta(before, &tree, history.changes.get(&root_id), paths),
                        before.report.omitted_entry_count,
                    )),
                    _ => None,
                };
                let report = tree.report.clone();
                history.trees.insert(root_id.clone(), tree);
                if let Some((changes, before_omitted)) = delta {
                    let omitted = (before_omitted != report.omitted_entry_count)
                        .then_some(report.omitted_entry_count);
                    if changes.is_empty() && omitted.is_none() {
                        return Ok(());
                    }
                    let event = Event::Builtin(BuiltinEvent::FilesChanged(FilesChanged {
                        root_id,
                        revision: PositiveCount::ONE,
                        changes,
                        omitted_entry_count: omitted,
                    }));
                    let mut filtered = self.services.filter.event(event)?;
                    let Some(Event::Builtin(BuiltinEvent::FilesChanged(delta))) = filtered.pop()
                    else {
                        return Err(Error::Task);
                    };
                    let one_part =
                        before_omitted != Count::ZERO || report.omitted_entry_count != Count::ZERO;
                    let mut snapshot = SnapshotReport::Tree(report);
                    self.services.filter.snapshot(&mut snapshot)?;
                    prepared.push(Report::Delta(delta, one_part, snapshot));
                } else {
                    self.prepare_snapshot(root_id, SnapshotReport::Tree(report), prepared)?;
                }
                return Ok(());
            }
            FileReport::Changes { root_id, report } => {
                if matches!(capture, Capture::Watch(_))
                    && history.changes.get(&root_id) == Some(&report)
                {
                    return Ok(());
                }
                history.changes.insert(root_id.clone(), report.clone());
                self.prepare_snapshot(root_id, SnapshotReport::Changes(report), prepared)?;
                return Ok(());
            }
            FileReport::Unavailable(report) => {
                history.trees.remove(&report.root_id);
                history.changes.remove(&report.root_id);
                BuiltinEvent::FilesUnavailable(report)
            }
            FileReport::Ports(ports) => {
                if matches!(capture, Capture::Optional(_)) && history.ports.as_ref() == Some(&ports)
                {
                    return Ok(());
                }
                history.ports = Some(ports.clone());
                BuiltinEvent::PortsUpdated(PortsUpdated {
                    refresh_command_id: id,
                    ports,
                })
            }
            FileReport::Skills { claude, codex } => {
                if matches!(capture, Capture::Optional(_))
                    && history
                        .skills
                        .as_ref()
                        .is_some_and(|previous| previous.0 == claude && previous.1 == codex)
                {
                    return Ok(());
                }
                history.skills = Some((claude.clone(), codex.clone()));
                BuiltinEvent::SkillsUpdated(SkillsUpdated {
                    refresh_command_id: id,
                    claude,
                    codex,
                })
            }
        };
        let event = Event::Builtin(event);
        if negotiated.allows(&event) {
            prepared.extend(
                self.services
                    .filter
                    .event(event)?
                    .into_iter()
                    .map(Report::Event),
            );
        }
        Ok(())
    }

    fn prepare_snapshot(
        &self,
        root: RootId,
        mut snapshot: SnapshotReport,
        prepared: &mut Vec<Report>,
    ) -> Result<(), Error> {
        self.services.filter.snapshot(&mut snapshot)?;
        prepared.push(Report::Snapshot(root, snapshot));
        Ok(())
    }
}

pub(super) fn allows_report(target: &RefreshReport, negotiated: &Negotiated) -> bool {
    let capability = match target {
        RefreshReport::Ports => KnownCapability::Ports,
        RefreshReport::Skills => KnownCapability::Skills,
        _ => return true,
    };
    negotiated.capabilities.contains(&capability)
}
