//! Turn complete captures into filtered file and optional report events.

use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::files::reports::{RefreshReport, ReportRefresh, SnapshotReport};
use runner_protocol::handshake::KnownCapability;
use runner_protocol::ids::{CommandId, RootId};
use runner_protocol::optional_reports::{PortsUpdated, SkillsUpdated};

use crate::error::Error;
use crate::link::Negotiated;
use crate::services::{FileReport, ReportRequest};
use crate::state::Change;

use super::Shared;

enum Report {
    Snapshot(RootId, SnapshotReport),
    Event(Event),
}

impl Shared {
    pub(super) async fn file_reports(
        &self,
        negotiated: Arc<Negotiated>,
        refresh: Option<ReportRefresh>,
    ) -> Result<(), Error> {
        let request = ReportRequest {
            roots: &self.settings.roots,
            refresh: refresh.as_ref().map(|refresh| &refresh.report),
            capabilities: &negotiated.capabilities,
        };
        if request
            .refresh
            .is_some_and(|target| !allows_report(target, &negotiated))
        {
            return Ok(());
        }
        let id = refresh.as_ref().map(|refresh| refresh.command_id.clone());
        let reports = match self.services.files.report(request).await {
            Ok(reports) => reports,
            Err(_) => return self.service_warning(id).await,
        };
        let mut filtered = Vec::new();
        for capture in reports {
            match report(capture, id.clone()) {
                Report::Snapshot(root, mut report) => {
                    self.services.filter.snapshot(&mut report)?;
                    filtered.push(Report::Snapshot(root, report));
                }
                Report::Event(event) if negotiated.allows(&event) => {
                    filtered.extend(
                        self.services
                            .filter
                            .event(event)?
                            .into_iter()
                            .map(Report::Event),
                    );
                }
                _ => {}
            }
        }
        if filtered.is_empty() {
            return Ok(());
        }
        let at = self.services.clock.now()?;
        self.journal
            .edit(move |state| {
                if state.stream_id != negotiated.stream || (id.is_none() && !negotiated.open()) {
                    return Ok(Change::Skip(()));
                }
                for report in filtered {
                    match report {
                        Report::Snapshot(root, report) => {
                            state.append_snapshot(root, report, id.clone(), at)?
                        }
                        Report::Event(event) => state.append(event, at)?,
                    }
                }
                Ok(Change::Save(()))
            })
            .await
    }
}

fn report(capture: FileReport, id: Option<CommandId>) -> Report {
    let event = match capture {
        FileReport::Tree { root_id, report } => {
            return Report::Snapshot(root_id, SnapshotReport::Tree(report));
        }
        FileReport::Changes { root_id, report } => {
            return Report::Snapshot(root_id, SnapshotReport::Changes(report));
        }
        FileReport::Unavailable(report) => BuiltinEvent::FilesUnavailable(report),
        FileReport::Ports(ports) => BuiltinEvent::PortsUpdated(PortsUpdated {
            refresh_command_id: id,
            ports,
        }),
        FileReport::Skills { claude, codex } => BuiltinEvent::SkillsUpdated(SkillsUpdated {
            refresh_command_id: id,
            claude,
            codex,
        }),
    };
    Report::Event(Event::Builtin(event))
}

fn allows_report(target: &RefreshReport, negotiated: &Negotiated) -> bool {
    let capability = match target {
        RefreshReport::Ports => KnownCapability::Ports,
        RefreshReport::Skills => KnownCapability::Skills,
        _ => return true,
    };
    negotiated.capabilities.contains(&capability)
}
