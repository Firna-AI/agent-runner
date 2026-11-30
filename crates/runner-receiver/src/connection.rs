//! Shared transport lifetime and cancellation for an accepted connection.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Weak};

use runner_protocol::codec::Message;
use runner_protocol::handshake::{Hello, Welcome};
use runner_protocol::ids::ThreadId;
use runner_protocol::wire::PositiveCount;
use runner_transport::{Frame, Transport, error};
use tokio::sync::{Mutex, RwLock, watch};

use crate::budget::{Budget, Permit};
use crate::error::Error;
use crate::store::RunnerStore;

pub(crate) struct Connection {
    transport: Box<dyn Transport>,
    closed: watch::Sender<bool>,
    command_order: Mutex<BTreeMap<ThreadId, Weak<ThreadCommands>>>,
    pending_resends: Mutex<Vec<watch::Receiver<()>>>,
    budget: Option<Budget>,
    pub(crate) store: Arc<dyn RunnerStore>,
    pub(crate) hello: Arc<Hello>,
    pub(crate) welcome: Arc<Welcome>,
}

#[derive(Default)]
pub(crate) struct ThreadCommands {
    pub(crate) order: Mutex<()>,
    pub(crate) ends: RwLock<()>,
    pub(crate) notes: RwLock<()>,
}

impl Connection {
    pub(crate) fn new(
        transport: Box<dyn Transport>,
        store: Arc<dyn RunnerStore>,
        hello: Arc<Hello>,
        welcome: Arc<Welcome>,
    ) -> Self {
        Self {
            transport,
            closed: watch::Sender::new(false),
            command_order: Mutex::default(),
            pending_resends: Mutex::default(),
            budget: welcome.command_budget.map(Budget::new),
            store,
            hello,
            welcome,
        }
    }

    pub(crate) fn close(&self) {
        self.closed.send_replace(true);
    }

    pub(crate) async fn thread_commands(&self, thread: &ThreadId) -> Arc<ThreadCommands> {
        let mut orders = self.command_order.lock().await;
        if let Some(order) = orders.get(thread).and_then(Weak::upgrade) {
            return order;
        }
        orders.retain(|_, order| order.strong_count() > 0);
        let order = Arc::new(ThreadCommands::default());
        orders.insert(thread.clone(), Arc::downgrade(&order));
        order
    }

    pub(crate) async fn track_resend(&self) -> watch::Sender<()> {
        let (command, finished) = watch::channel(());
        let mut pending = self.pending_resends.lock().await;
        pending.retain(|finished| finished.has_changed().is_ok());
        pending.push(finished);
        command
    }

    pub(crate) async fn wait_for_resends(&self) -> Result<(), Error> {
        let pending = std::mem::take(&mut *self.pending_resends.lock().await);
        self.while_open(async move {
            for mut finished in pending {
                let _ = finished.changed().await;
            }
        })
        .await
    }

    pub(crate) async fn while_open<T>(
        &self,
        operation: impl Future<Output = T>,
    ) -> Result<T, Error> {
        let mut closed = self.closed.subscribe();
        tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => Err(Error::Closed),
            result = operation => Ok(result),
        }
    }

    pub(crate) async fn receive(&self) -> Result<Option<Frame>, Error> {
        Ok(self.while_open(self.transport.receive()).await??)
    }

    pub(crate) async fn send(&self, message: &Message) -> Result<(), Error> {
        let permit = if matches!(message, Message::Command(command) if command.uses_command_budget())
        {
            self.reserve_command().await?
        } else {
            None
        };
        self.send_reserved(message, permit).await
    }

    pub(crate) async fn reserve_command(&self) -> Result<Option<Permit<'_>>, Error> {
        match &self.budget {
            Some(budget) => self.while_open(budget.reserve()).await?.map(Some),
            None => Ok(None),
        }
    }

    pub(crate) fn renew_commands(&self, commands: PositiveCount) -> Result<(), Error> {
        self.budget
            .as_ref()
            .ok_or(Error::UnexpectedMessage)?
            .renew(commands)
    }

    pub(crate) async fn send_reserved(
        &self,
        message: &Message,
        permit: Option<Permit<'_>>,
    ) -> Result<(), Error> {
        let result = self
            .while_open(async {
                let mut write = WriteGuard {
                    connection: self,
                    in_progress: true,
                };
                let result = self.transport.send(message).await;
                write.in_progress = false;
                result
            })
            .await?;
        if let Err(source) = result {
            if !matches!(source, error::Error::Protocol { .. }) {
                self.close();
            }
            return Err(Error::Transport(source));
        }
        if let Some(permit) = permit {
            permit.spend();
        }
        Ok(())
    }
}

struct WriteGuard<'a> {
    connection: &'a Connection,
    in_progress: bool,
}

impl Drop for WriteGuard<'_> {
    fn drop(&mut self) {
        if self.in_progress {
            self.connection.close();
        }
    }
}
