//! Welcome reports, request correlation, and negotiated extension callbacks.

use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::extensions::{ExtensionCommand, ExtensionEvent};
use runner_protocol::files::reports::{RefreshReport, ReportRefresh, SnapshotReport};
use runner_protocol::handshake::KnownCapability;
use runner_protocol::wire::PositiveCount;
use tokio::sync::mpsc;

use crate::error::Error;
use crate::link::Negotiated;
use crate::services::{ExtensionStart, FileReport, ReportRequest};
use crate::state::{Change, State};

use super::Shared;

pub(super) enum ReportJob {
    Initial(Arc<Negotiated>),
    Refresh(ReportRefresh, Arc<Negotiated>),
    Stats,
    Update,
    Extension(ExtensionCommand, Arc<Negotiated>),
}

pub(super) async fn run_jobs(
    shared: Arc<Shared>,
    mut jobs: mpsc::UnboundedReceiver<ReportJob>,
) -> Result<(), Error> {
    while let Some(job) = jobs.recv().await {
        match job {
            ReportJob::Initial(negotiated) => shared.initial_reports(negotiated).await?,
            ReportJob::Refresh(command, negotiated) => {
                shared.file_reports(negotiated, Some(command)).await?
            }
            ReportJob::Stats => shared.stats().await?,
            ReportJob::Update => {
                if shared.services.updater.check().await.is_err() {
                    shared.service_warning().await?;
                }
            }
            ReportJob::Extension(command, negotiated) => {
                shared.extension_command(&negotiated, command).await?
            }
        }
    }
    Ok(())
}

impl Shared {
    async fn initial_reports(&self, negotiated: Arc<Negotiated>) -> Result<(), Error> {
        if !negotiated.open() {
            return Ok(());
        }
        self.file_reports(negotiated.clone(), None).await?;
        if !negotiated.open() {
            return Ok(());
        }
        self.stats().await?;
        for reporter in &self.services.extensions {
            let name = reporter.name();
            if negotiated.open() && negotiated.active(name.as_str()) {
                match reporter.report().await {
                    Ok(events) => {
                        self.extension_events(&negotiated, name.as_str(), events)
                            .await?
                    }
                    Err(_) => self.service_warning().await?,
                }
            }
        }
        let at = self.services.clock.now()?;
        self.journal
            .edit(move |state| {
                if !negotiated.open() || state.stream_id != negotiated.stream {
                    return Ok(Change::Skip(()));
                }
                state.append(Event::Builtin(BuiltinEvent::RunnerReady), at)?;
                Ok(Change::Save(()))
            })
            .await
    }

    async fn stats(&self) -> Result<(), Error> {
        let now = self.services.clock.now()?;
        match self.services.stats.read(&self.settings.roots, now).await {
            Ok(stats) => self.emit(BuiltinEvent::StatsUpdated(stats)).await,
            Err(_) => self.service_warning().await,
        }
    }

    async fn file_reports(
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
        let reports = match self.services.files.report(request).await {
            Ok(reports) => reports,
            Err(_) => return self.service_warning().await,
        };
        let mut events = Vec::new();
        for report in reports {
            let id = refresh.as_ref().map(|refresh| refresh.command_id.clone());
            let event = match report {
                FileReport::Snapshot(mut report) => {
                    report.refresh_command_id = id;
                    BuiltinEvent::FileSnapshot(report)
                }
                FileReport::Unavailable(report) => BuiltinEvent::FilesUnavailable(report),
                FileReport::Ports(mut report) => {
                    report.refresh_command_id = id;
                    BuiltinEvent::PortsUpdated(report)
                }
                FileReport::Skills(mut report) => {
                    report.refresh_command_id = id;
                    BuiltinEvent::SkillsUpdated(report)
                }
            };
            let event = Event::Builtin(event);
            if negotiated.allows(&event) {
                events.extend(self.services.filter.event(event)?);
            }
        }
        if events.is_empty() {
            return Ok(());
        }
        let at = self.services.clock.now()?;
        self.journal
            .edit(move |state| {
                if state.stream_id != negotiated.stream || (refresh.is_none() && !negotiated.open())
                {
                    return Ok(Change::Skip(()));
                }
                for mut event in events {
                    state.assign_revision(&mut event)?;
                    state.append(event, at)?;
                }
                Ok(Change::Save(()))
            })
            .await
    }

    pub(super) async fn agent_start(
        &self,
        negotiated: &Negotiated,
        start: &ExtensionStart,
    ) -> Result<(), Error> {
        for reporter in &self.services.extensions {
            let name = reporter.name();
            if negotiated.active(name.as_str()) {
                match reporter.agent_start(start).await {
                    Ok(events) => {
                        self.extension_events(negotiated, name.as_str(), events)
                            .await?
                    }
                    Err(_) => self.service_warning().await?,
                }
            }
        }
        Ok(())
    }

    async fn extension_command(
        &self,
        negotiated: &Negotiated,
        command: ExtensionCommand,
    ) -> Result<(), Error> {
        for reporter in &self.services.extensions {
            let name = reporter.name();
            if name.as_str() == command.message_type.extension_name() {
                return match reporter.command(command).await {
                    Ok(events) => {
                        self.extension_events(negotiated, name.as_str(), events)
                            .await
                    }
                    Err(_) => self.service_warning().await,
                };
            }
        }
        Ok(())
    }

    async fn extension_events(
        &self,
        negotiated: &Negotiated,
        namespace: &str,
        reports: Vec<ExtensionEvent>,
    ) -> Result<(), Error> {
        let mut events = Vec::new();
        for report in reports {
            if report.message_type.extension_name() == namespace
                && self
                    .services
                    .filter
                    .identity(report.message_type.as_str())
                    .is_ok()
            {
                events.extend(self.services.filter.event(Event::Extension(report))?);
            }
        }
        if events.is_empty() {
            return Ok(());
        }
        let at = self.services.clock.now()?;
        let stream = negotiated.stream.clone();
        self.journal
            .edit(move |state| {
                if state.stream_id != stream {
                    return Ok(Change::Skip(()));
                }
                for event in events {
                    state.append(event, at)?;
                }
                Ok(Change::Save(()))
            })
            .await
    }

    async fn service_warning(&self) -> Result<(), Error> {
        self.warn(
            "service_failed",
            "A runner service could not complete its request.",
            None,
            None,
        )
        .await
    }
}

impl State {
    fn assign_revision(&mut self, event: &mut Event) -> Result<(), Error> {
        if let Event::Builtin(BuiltinEvent::FileSnapshot(report)) = event {
            let revisions = self.reports.entry(report.part.root_id.clone()).or_default();
            let current = match report.report {
                SnapshotReport::Tree(_) => &mut revisions.tree,
                SnapshotReport::Changes(_) => &mut revisions.changes,
            };
            if report.part.part_number == PositiveCount::ONE {
                *current = Some(match *current {
                    Some(revision) => revision.next()?,
                    None => PositiveCount::ONE,
                });
            }
            report.part.revision = current.ok_or(Error::InvalidState)?;
        }
        Ok(())
    }
}

fn allows_report(target: &RefreshReport, negotiated: &Negotiated) -> bool {
    let capability = match target {
        RefreshReport::Ports => KnownCapability::Ports,
        RefreshReport::Skills => KnownCapability::Skills,
        _ => return true,
    };
    negotiated.capabilities.contains(&capability)
}
