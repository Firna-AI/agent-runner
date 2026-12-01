//! Welcome reports, request correlation, and negotiated extension callbacks.

use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::extensions::{ExtensionCommand, ExtensionEvent};
use runner_protocol::files::reports::ReportRefresh;
use runner_protocol::ids::CommandId;
use tokio::sync::{mpsc, oneshot, watch};

use crate::error::Error;
use crate::link::{CommandPermit, Negotiated};
use crate::services::ExtensionStart;
use crate::state::Change;

use super::Shared;
use super::file_updates::{FileHistory, FileRuntime};

pub(super) enum ReportJob {
    Initial(Arc<Negotiated>),
    Refresh(ReportRefresh, Arc<Negotiated>),
    Stats,
    TimedStats(Arc<Negotiated>, oneshot::Sender<()>),
    Extension(ExtensionCommand, Arc<Negotiated>),
}

pub(super) async fn run_jobs(
    shared: Arc<Shared>,
    mut jobs: mpsc::UnboundedReceiver<(ReportJob, CommandPermit)>,
    pending: watch::Sender<usize>,
) -> Result<(), Error> {
    let mut files = FileRuntime::new(&shared);
    loop {
        let (job, permit) = tokio::select! {
            job = jobs.recv() => match job {
                Some(job) => job,
                None => return Ok(()),
            },
            update = files.next() => {
                files.publish(&shared, update).await?;
                continue;
            }
        };
        drop(permit);
        let counts_as_command = !matches!(&job, ReportJob::TimedStats(..));
        match job {
            ReportJob::Initial(negotiated) => {
                files.connected(negotiated.clone());
                shared
                    .initial_reports(negotiated, &mut files.history)
                    .await?;
            }
            ReportJob::Refresh(command, negotiated) => {
                shared
                    .file_reports(negotiated, Some(&command), &mut files.history)
                    .await?
            }
            ReportJob::Stats => shared.stats().await?,
            ReportJob::TimedStats(connection, finished) => {
                shared.timed_stats(connection, finished).await?;
            }
            ReportJob::Extension(command, negotiated) => {
                shared.extension_command(&negotiated, command).await?
            }
        }
        if counts_as_command {
            pending.send_modify(|count| *count -= 1);
        }
    }
}

impl Shared {
    async fn initial_reports(
        &self,
        negotiated: Arc<Negotiated>,
        history: &mut FileHistory,
    ) -> Result<(), Error> {
        if negotiated.dropped_tools {
            self.warn(
                "invalid_backend_tool",
                "The welcome contained invalid backend tools.",
                None,
                None,
            )
            .await?;
        }
        if !negotiated.open() {
            return Ok(());
        }
        self.file_reports(negotiated.clone(), None, history).await?;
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
                    Err(_) => self.service_warning(None).await?,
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
                    Err(_) => self.service_warning(None).await?,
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
                    Err(_) => self.service_warning(None).await,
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

    pub(super) async fn service_warning(&self, id: Option<CommandId>) -> Result<(), Error> {
        self.warn(
            "service_failed",
            "A runner service could not complete its request.",
            None,
            id,
        )
        .await
    }
}
