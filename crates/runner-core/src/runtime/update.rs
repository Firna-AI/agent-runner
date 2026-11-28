//! Schedule update checks and coordinate trial starts and idle swaps.

use std::future::{Future, pending};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use runner_protocol::handshake::ProtocolVersion;
use runner_protocol::ids::CommandId;
use tokio::sync::{mpsc, watch};

use crate::error::Error;
use crate::settings::Settings;
use crate::update::{CheckOutcome, SwapError, UpdateError, Updater};

use super::reports::ReportJob;
use super::{Shared, Shutdown};

const CHECK_INTERVAL: Duration = Duration::from_secs(600);
const IDLE_TIME: Duration = Duration::from_secs(120);
const STAGED_POLL: Duration = Duration::from_secs(5);

pub(super) struct UpdateRun {
    pub(super) enabled: bool,
    trial: bool,
    reconnectable: AtomicBool,
    welcome: watch::Sender<WelcomePhase>,
    swap_requested: AtomicBool,
    swap_attempted: AtomicBool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum WelcomePhase {
    Waiting,
    Received,
    Recorded,
}

impl UpdateRun {
    pub(super) async fn start(settings: &Settings, updater: &dyn Updater) -> Result<Self, Error> {
        let supported = cfg!(target_os = "linux") && settings.update.enabled;
        let enabled = supported && updater.available();
        let trial = supported
            && updater
                .pending_confirmation()
                .await
                .or(Err(Error::UpdateStartup))?;
        Ok(Self {
            enabled,
            trial,
            reconnectable: AtomicBool::new(false),
            welcome: watch::Sender::new(WelcomePhase::Waiting),
            swap_requested: AtomicBool::new(false),
            swap_attempted: AtomicBool::new(false),
        })
    }

    async fn first_welcome(&self, phase: WelcomePhase) {
        let mut welcome = self.welcome.subscribe();
        let _ = welcome.wait_for(|&value| value >= phase).await;
    }

    pub(super) fn finish(&self, result: Result<(), Error>) -> Result<(), Error> {
        result?;
        if self.trial && *self.welcome.borrow() != WelcomePhase::Recorded {
            return Err(Error::UpdateStartup);
        }
        Ok(())
    }

    pub(super) fn request_swap(&self) {
        self.swap_requested.store(true, Ordering::Relaxed);
    }
}

impl Shared {
    pub(crate) fn update_received_welcome(&self, reconnectable: bool) {
        self.update
            .reconnectable
            .store(reconnectable, Ordering::Relaxed);
        self.update.welcome.send_if_modified(|phase| {
            if *phase == WelcomePhase::Waiting {
                *phase = WelcomePhase::Received;
                return true;
            }
            false
        });
    }

    pub(crate) async fn update_welcome(&self, accepted: &[ProtocolVersion]) -> Result<(), Error> {
        if self.update.enabled || self.update.trial {
            match self.services.updater.welcome(accepted).await {
                Ok(()) => {
                    self.update.welcome.send_replace(WelcomePhase::Recorded);
                }
                Err(_)
                    if self.update.trial
                        && *self.update.welcome.borrow() != WelcomePhase::Recorded =>
                {
                    return Err(Error::UpdateStartup);
                }
                Err(error) => self.update_warning(error, None).await?,
            }
        }
        Ok(())
    }

    pub(super) async fn update_deadline(&self) -> Result<(), Error> {
        if self.update.trial {
            let timeout = Duration::from_secs(self.settings.update.confirm_seconds);
            tokio::select! {
                biased;
                _ = self.update.first_welcome(WelcomePhase::Received) => {},
                _ = self.services.clock.sleep(timeout) => return Err(Error::UpdateConfirmation),
            }
        }
        pending().await
    }

    pub(super) async fn periodic_updates(&self) -> Result<(), Error> {
        if !self.update.enabled {
            return pending().await;
        }
        let (errors, mut warnings) = watch::channel(None);
        let checks = async {
            let mut welcomed = false;
            loop {
                let awaiting = match self.services.updater.check_release().await {
                    Ok(result) => matches!(result, CheckOutcome::AwaitingWelcome),
                    Err(error) => {
                        errors.send_replace(Some(error));
                        false
                    }
                };
                if awaiting && !welcomed {
                    tokio::select! {
                        _ = self.update.first_welcome(WelcomePhase::Recorded) => welcomed = true,
                        _ = self.services.clock.sleep(CHECK_INTERVAL) => {},
                    }
                } else {
                    self.services.clock.sleep(CHECK_INTERVAL).await;
                }
            }
        };
        let report_warnings = async {
            while warnings.changed().await.is_ok() {
                let warning = *warnings.borrow_and_update();
                if let Some(error) = warning {
                    self.update_warning(error, None).await?;
                }
            }
            Ok(())
        };
        tokio::select! {
            result = checks => result,
            result = report_warnings => result,
        }
    }

    async fn check_update(&self, id: CommandId) -> Result<(), Error> {
        match self.services.updater.check_release().await {
            Ok(_) => Ok(()),
            Err(error) => self.update_warning(error, Some(id)).await,
        }
    }

    pub(super) async fn idle_update(&self) -> Result<(), Error> {
        if !self.update.enabled || self.update.swap_attempted.load(Ordering::Relaxed) {
            return pending().await;
        }
        self.update.first_welcome(WelcomePhase::Recorded).await;
        if !self.update.reconnectable.load(Ordering::Relaxed) {
            return pending().await;
        }
        self.services.clock.sleep(IDLE_TIME).await;
        let mut warned = false;
        loop {
            match self.services.updater.staged().await {
                Ok(true) => return Ok(()),
                Ok(false) => warned = false,
                Err(error) if !warned => {
                    self.update_warning(error, None).await?;
                    warned = true;
                }
                Err(_) => {}
            }
            self.services.clock.sleep(STAGED_POLL).await;
        }
    }

    pub(super) async fn swap_after_drain(&self, shutdown: &mut Shutdown) -> Result<bool, Error> {
        if !self.update.swap_requested.swap(false, Ordering::Relaxed) {
            return Ok(false);
        }
        self.update.swap_attempted.store(true, Ordering::Relaxed);
        tokio::select! {
            biased;
            _ = shutdown => return Ok(false),
            _ = std::future::ready(()) => {},
        }
        match self.services.updater.swap().await {
            Ok(never) => match never {},
            Err(SwapError::Changed) => Err(Error::UpdateStartup),
            Err(SwapError::Unchanged) => {
                self.update_warning(UpdateError::Failed, None).await?;
                Ok(true)
            }
        }
    }

    async fn update_warning(&self, error: UpdateError, id: Option<CommandId>) -> Result<(), Error> {
        let (code, message) = match error {
            UpdateError::Refused => ("update_refused", "The runner refused the release."),
            UpdateError::Failed => ("update_failed", "The runner could not complete the update."),
        };
        self.warn(code, message, None, id).await
    }
}

pub(super) fn shutdown_for_updates(shutdown: Shutdown) -> (watch::Sender<bool>, Shutdown) {
    let (stop, mut stopped) = watch::channel(false);
    let combined = Box::pin(async move {
        tokio::select! {
            _ = shutdown => {},
            _ = stopped.wait_for(|&stop| stop) => {},
        }
    });
    (stop, combined)
}

impl Shared {
    pub(super) async fn run_with_updates(
        &self,
        run: impl Future<Output = Result<(), Error>>,
        stop: watch::Sender<bool>,
    ) -> Result<(), Error> {
        let updates = async {
            tokio::select! {
                biased;
                result = self.update_deadline() => result,
                result = self.periodic_updates() => result,
            }
        };
        tokio::pin!(run);
        tokio::select! {
            biased;
            result = updates => {
                stop.send_replace(true);
                result.and(run.await)
            }
            result = &mut run => self.update.finish(result),
        }
    }
}

/// Counts queued and running service commands until their work is complete.
pub(super) struct ServiceJobs {
    pub(super) queue: mpsc::UnboundedSender<ReportJob>,
    pub(super) checks: mpsc::UnboundedSender<CommandId>,
    pub(super) pending: watch::Sender<usize>,
}

impl ServiceJobs {
    pub(super) fn send(&self, job: ReportJob) -> Result<(), Error> {
        self.pending.send_modify(|count| *count += 1);
        self.queue.send(job).or(Err(Error::Task))
    }

    pub(super) fn check(&self, id: CommandId) -> Result<(), Error> {
        self.pending.send_modify(|count| *count += 1);
        self.checks.send(id).or(Err(Error::Task))
    }
}

pub(super) async fn run_checks(
    shared: Arc<Shared>,
    mut checks: mpsc::UnboundedReceiver<CommandId>,
    pending: watch::Sender<usize>,
) -> Result<(), Error> {
    while let Some(id) = checks.recv().await {
        shared.check_update(id).await?;
        pending.send_modify(|count| *count -= 1);
    }
    Ok(())
}
