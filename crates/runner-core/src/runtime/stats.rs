//! Resource reporting settings and scheduling.

use std::convert::Infallible;
use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::stats::StatsUpdated;
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};

use crate::error::Error;
use crate::link::{Inbound, Negotiated};
use crate::state::Change;

use super::Shared;

/// Runtime settings for resource reporting.
#[derive(Clone, Deserialize)]
pub struct StatsSettings {
    /// Seconds between timed samples. Zero disables timed samples.
    #[serde(default = "default_interval_seconds")]
    pub interval_seconds: u64,
}

impl Default for StatsSettings {
    fn default() -> Self {
        Self {
            interval_seconds: default_interval_seconds(),
        }
    }
}

fn default_interval_seconds() -> u64 {
    30
}

impl Shared {
    /// Keep at most one timed sample pending for this connection.
    pub(crate) async fn schedule_stats(
        &self,
        engine: &mpsc::UnboundedSender<Inbound>,
        connection: &Arc<Negotiated>,
    ) -> Infallible {
        let interval = Duration::from_secs(self.settings.stats.interval_seconds);
        if !interval.is_zero() {
            loop {
                self.services.clock.sleep(interval).await;
                let (finished, sample) = oneshot::channel();
                if engine
                    .send(Inbound::TimedStats(connection.clone(), finished))
                    .is_err()
                    || sample.await.is_err()
                {
                    break;
                }
            }
        }
        pending().await
    }

    pub(super) async fn timed_stats(
        &self,
        connection: Arc<Negotiated>,
        mut finished: oneshot::Sender<()>,
    ) -> Result<(), Error> {
        if !connection.open() {
            return Ok(());
        }
        let at = self.services.clock.now()?;
        let result = tokio::select! {
            biased;
            _ = finished.closed() => return Ok(()),
            result = self.services.stats.read(&self.settings.roots, at) => result,
        };
        if connection.open() {
            match result {
                Ok(stats) => self.emit_timed_stats(connection, stats).await?,
                Err(_) => self.service_warning(None).await?,
            }
        }
        let _ = finished.send(());
        Ok(())
    }

    pub(super) async fn stats(&self) -> Result<(), Error> {
        let at = self.services.clock.now()?;
        match self.services.stats.read(&self.settings.roots, at).await {
            Ok(stats) => self.emit(BuiltinEvent::StatsUpdated(stats)).await,
            Err(_) => self.service_warning(None).await,
        }
    }

    async fn emit_timed_stats(
        &self,
        connection: Arc<Negotiated>,
        stats: StatsUpdated,
    ) -> Result<(), Error> {
        let event = BuiltinEvent::StatsUpdated(stats);
        let events = self.services.filter.event(Event::Builtin(event))?;
        let time = self.services.clock.now()?;
        self.journal
            .edit(move |state| {
                if !connection.open() || state.stream_id != connection.stream || events.is_empty() {
                    return Ok(Change::Skip(()));
                }
                for event in events {
                    state.append(event, time)?;
                }
                Ok(Change::Save(()))
            })
            .await
    }
}
