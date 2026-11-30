//! Serial transactions that remain atomic if their caller is cancelled.

use std::sync::Arc;

use runner_protocol::envelope::EventEnvelope;
use runner_protocol::ids::StreamId;
use runner_protocol::wire::Count;
use tokio::sync::{Mutex, watch};

use crate::disk::Disk;
use crate::error::{DiskError, Error};

use super::guards::{GuardKey, PendingGuards};
use super::records::State;

pub(crate) enum Change<T> {
    Save(T),
    Skip(T),
}

#[derive(Clone)]
pub(crate) struct Journal(Arc<Inner>);

struct Inner {
    state: Mutex<Committed>,
    pending_guards: PendingGuards,
    disk: Arc<dyn Disk>,
    changes: watch::Sender<()>,
    reconciled: watch::Sender<bool>,
}

struct Committed {
    state: State,
    uncertain: bool,
}

impl Journal {
    pub(crate) async fn open(disk: Arc<dyn Disk>, new_stream: StreamId) -> Result<Self, Error> {
        let state = match disk.load().await? {
            Some(bytes) => State::decode(&bytes)?,
            None => {
                let state = State::new(new_stream);
                disk.save(serde_json::to_vec(&state).or(Err(Error::InvalidState))?)
                    .await?;
                state
            }
        };
        Ok(Self(Arc::new(Inner {
            state: Mutex::new(Committed {
                state,
                uncertain: false,
            }),
            pending_guards: PendingGuards::default(),
            disk,
            changes: watch::Sender::new(()),
            reconciled: watch::Sender::new(false),
        })))
    }

    pub(crate) fn watch(&self) -> watch::Receiver<()> {
        self.0.changes.subscribe()
    }

    pub(crate) fn reconciled(&self) -> bool {
        *self.0.reconciled.borrow()
    }

    pub(crate) fn pin_guards(&self, keys: Vec<GuardKey>) -> Result<Vec<Arc<()>>, Error> {
        self.0.pending_guards.pin(keys)
    }

    pub(super) fn pending_guards(&self) -> PendingGuards {
        self.0.pending_guards.clone()
    }

    pub(crate) async fn stream_id(&self) -> StreamId {
        self.0.state.lock().await.state.stream_id.clone()
    }

    pub(crate) async fn inspect<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&self.0.state.lock().await.state)
    }

    pub(crate) async fn next(
        &self,
        stream: &StreamId,
        sent: Count,
    ) -> Result<Option<EventEnvelope>, Error> {
        let current = self.0.state.lock().await;
        if current.uncertain {
            return Err(DiskError::CommitUncertain.into());
        }
        let state = &current.state;
        if state.stream_id != *stream {
            return Err(Error::Disconnected);
        }
        let offset = sent.get().saturating_sub(state.confirmed.get());
        Ok(usize::try_from(offset)
            .ok()
            .and_then(|offset| state.outbox.get(offset))
            .cloned())
    }

    pub(crate) async fn edit<T: Send + 'static>(
        &self,
        edit: impl FnOnce(&mut State) -> Result<Change<T>, Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.0
            .reconciled
            .subscribe()
            .wait_for(|ready| *ready)
            .await
            .or(Err(Error::Task))?;
        self.transact(edit, false).await
    }

    pub(super) async fn reconcile<T: Send + 'static>(
        &self,
        edit: impl FnOnce(&mut State) -> Result<Change<T>, Error> + Send + 'static,
    ) -> Result<T, Error> {
        self.transact(edit, true).await
    }

    async fn transact<T: Send + 'static>(
        &self,
        edit: impl FnOnce(&mut State) -> Result<Change<T>, Error> + Send + 'static,
        reconcile: bool,
    ) -> Result<T, Error> {
        let inner = self.0.clone();
        tokio::spawn(async move {
            let mut committed = inner.state.lock().await;
            if committed.uncertain {
                return Err(DiskError::CommitUncertain.into());
            }
            let mut candidate = committed.state.clone();
            let value = match edit(&mut candidate)? {
                Change::Skip(value) => value,
                Change::Save(value) => {
                    let bytes = serde_json::to_vec(&candidate).or(Err(Error::InvalidState))?;
                    if let Err(error) = inner.disk.save(bytes).await {
                        if error == DiskError::CommitUncertain {
                            committed.uncertain = true;
                            inner.changes.send_replace(());
                        }
                        return Err(error.into());
                    }
                    committed.state = candidate;
                    inner.changes.send_replace(());
                    value
                }
            };
            if reconcile {
                inner.reconciled.send_replace(true);
            }
            Ok(value)
        })
        .await
        .or(Err(Error::Task))?
    }
}
