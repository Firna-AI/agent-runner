//! Route commands to independent turn workers and ordered service jobs.

use std::collections::BTreeMap;
use std::future::pending;
use std::sync::Arc;

use runner_protocol::ids::{ThreadId, TurnId};
use runner_protocol::turn_events::TurnContext;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::agent::AgentStart;
use crate::error::Error;
use crate::link::{Inbound, Negotiated};

use super::file_queue::FileQueue;
use super::intake::Intake;
use super::reports::{ReportJob, run_jobs};
use super::turn::{TurnWorker, stopped};
use super::update_jobs::{ServiceJobs, run_checks};
use super::{Shared, Shutdown};

pub(super) struct Engine {
    pub(super) shared: Arc<Shared>,
    pub(super) active: BTreeMap<ThreadId, Active>,
    turns: JoinSet<(TurnContext, Result<(), Error>)>,
    pub(super) jobs: JoinSet<Result<(), Error>>,
    pub(super) file_queue: FileQueue,
}

pub(super) struct Active {
    pub(super) id: TurnId,
    pub(super) stop: watch::Receiver<bool>,
    pub(super) intake: Arc<Intake>,
}

impl Engine {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            active: BTreeMap::new(),
            turns: JoinSet::new(),
            jobs: JoinSet::new(),
            file_queue: FileQueue::default(),
        }
    }

    pub(super) async fn run(
        mut self,
        mut inbox: mpsc::UnboundedReceiver<Inbound>,
        shutdown: &mut Shutdown,
        mut stop: watch::Receiver<bool>,
    ) -> Result<(), Error> {
        let (queue, work) = mpsc::unbounded_channel();
        let (checks, update_work) = mpsc::unbounded_channel();
        let (pending, mut activity) = watch::channel(0);
        let jobs = ServiceJobs {
            queue,
            checks,
            pending,
        };
        self.jobs
            .spawn(run_jobs(self.shared.clone(), work, jobs.pending.clone()));
        self.jobs.spawn(run_checks(
            self.shared.clone(),
            update_work,
            jobs.pending.clone(),
        ));
        let mut result = self
            .drive(&mut inbox, shutdown, &mut stop, &jobs, &mut activity)
            .await;
        inbox.close();
        let pending_stops = self.shared.commands.shutdown()?;
        self.file_queue.abort();
        self.jobs.abort_all();
        while self.jobs.join_next().await.is_some() {}
        while let Some(worker) = self.turns.join_next().await {
            let ended = match worker {
                Ok((_, result)) => result,
                Err(_) => Err(Error::Task),
            };
            result = result.and(ended);
        }
        for (turn, pending) in pending_stops {
            result = result.and(pending.finish(&self.shared, turn).await);
        }
        if self.shared.journal.reconciled() {
            result = result.and(self.shared.recover().await);
        }
        result
    }

    async fn drive(
        &mut self,
        inbox: &mut mpsc::UnboundedReceiver<Inbound>,
        shutdown: &mut Shutdown,
        stop: &mut watch::Receiver<bool>,
        jobs: &ServiceJobs,
        activity: &mut watch::Receiver<usize>,
    ) -> Result<(), Error> {
        let shared = self.shared.clone();
        let mut idle = None;
        loop {
            let busy = *activity.borrow_and_update() != 0;
            if busy || !self.active.is_empty() || !self.file_queue.is_empty() {
                idle = None;
            } else {
                idle.get_or_insert_with(|| Box::pin(shared.idle_update()));
            }
            let try_swap = idle.is_some() && inbox.is_empty();
            tokio::select! {
                _ = &mut *shutdown => return Ok(()),
                _ = stopped(stop) => return Ok(()),
                completed = self.turns.join_next(), if !self.turns.is_empty() => {
                    if let Some(completed) = completed {
                        let (turn, result) = completed.or(Err(Error::Task))?;
                        if self.active.get(&turn.thread_id).is_some_and(|active| active.id == turn.turn_id) {
                            self.active.remove(&turn.thread_id);
                        }
                        self.shared.commands.resolved(&turn)?;
                        result?;
                    }
                }
                completed = self.jobs.join_next(), if !self.jobs.is_empty() => {
                    if let Some(result) = completed { result.or(Err(Error::Task))??; }
                }
                completed = self.file_queue.next() => self.resume_file_commands(completed?, jobs).await?,
                inbound = inbox.recv() => match inbound {
                    Some(Inbound::Welcome(negotiated)) => {
                        idle = None;
                        jobs.send(ReportJob::Initial(negotiated), Default::default())?;
                    }
                    Some(Inbound::Command(command, negotiated)) => {
                        idle = None;
                        self.order_file_command(command, negotiated, jobs).await?;
                    }
                    Some(Inbound::TimedStats(connection, finished)) => {
                        jobs.queue.send((ReportJob::TimedStats(connection, finished), Default::default())).or(Err(Error::Task))?;
                    }
                    None => return Ok(()),
                },
                _ = async { let _ = activity.wait_for(|&count| count == 0).await; }, if busy => {},
                result = async {
                    match &mut idle {
                        Some(timer) => timer.await,
                        None => pending().await,
                    }
                }, if try_swap => {
                    idle = None;
                    result?;
                    if inbox.is_empty() {
                        inbox.close();
                        self.shared.update.request_swap();
                        return Ok(());
                    }
                }
            }
        }
    }

    pub(super) fn start(
        &mut self,
        request: AgentStart,
        negotiated: Arc<Negotiated>,
    ) -> Result<(), Error> {
        let turn = request.turn.clone();
        let stop = self
            .shared
            .commands
            .dispatched(&turn, true)?
            .ok_or(Error::Task)?;
        let (commands, work) = mpsc::unbounded_channel();
        let intake = Arc::new(Intake::new(commands));
        self.active.insert(
            turn.thread_id.clone(),
            Active {
                id: turn.turn_id.clone(),
                stop: stop.clone(),
                intake: intake.clone(),
            },
        );
        let worker = TurnWorker {
            shared: self.shared.clone(),
            request,
            negotiated,
            stop,
            commands: work,
            intake,
        };
        self.turns.spawn(async move { (turn, worker.run().await) });
        Ok(())
    }
}
