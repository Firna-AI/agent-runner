//! Track update commands separately from ordered report work.

use std::sync::Arc;

use runner_protocol::ids::CommandId;
use tokio::sync::{mpsc, watch};

use crate::error::Error;
use crate::link::CommandPermit;

use super::Shared;
use super::reports::ReportJob;

/// Counts queued and running service commands until their work is complete.
pub(super) struct ServiceJobs {
    pub(super) queue: mpsc::UnboundedSender<(ReportJob, CommandPermit)>,
    pub(super) checks: mpsc::UnboundedSender<(CommandId, CommandPermit)>,
    pub(super) pending: watch::Sender<usize>,
}

impl ServiceJobs {
    pub(super) fn send(&self, job: ReportJob, permit: CommandPermit) -> Result<(), Error> {
        self.pending.send_modify(|count| *count += 1);
        self.queue.send((job, permit)).or(Err(Error::Task))
    }

    pub(super) fn check(&self, id: CommandId, permit: CommandPermit) -> Result<(), Error> {
        self.pending.send_modify(|count| *count += 1);
        self.checks.send((id, permit)).or(Err(Error::Task))
    }
}

pub(super) async fn run_checks(
    shared: Arc<Shared>,
    mut checks: mpsc::UnboundedReceiver<(CommandId, CommandPermit)>,
    pending: watch::Sender<usize>,
) -> Result<(), Error> {
    while let Some((id, permit)) = checks.recv().await {
        drop(permit);
        shared.check_update(id).await?;
        pending.send_modify(|count| *count -= 1);
    }
    Ok(())
}
