//! Shared transport lifetime and cancellation for an accepted connection.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Weak};

use runner_protocol::codec::Message;
use runner_protocol::command_budget::{CommandBudget, CommandClass};
use runner_protocol::handshake::{Capability, Hello, KnownCapability, Welcome};
use runner_protocol::ids::ThreadId;
use runner_protocol::wire::Count;
use runner_transport::{Frame, Transport, error};
use tokio::sync::{Mutex, RwLock, watch};

use crate::budget::{Budget, Permit};
use crate::error::Error;
use crate::stop::StopRequests;
use crate::store::RunnerStore;

pub(crate) struct Connection {
    transport: Box<dyn Transport>,
    closed: watch::Sender<bool>,
    command_order: Mutex<BTreeMap<ThreadId, Weak<ThreadCommands>>>,
    pending_resends: Mutex<Vec<watch::Receiver<()>>>,
    budget: Budget,
    pub(crate) stop_requests: StopRequests,
    pub(crate) store: Arc<dyn RunnerStore>,
    pub(crate) hello: Arc<Hello>,
    pub(crate) welcome: Arc<Welcome>,
}

#[derive(Default)]
pub(crate) struct ThreadCommands {
    pub(crate) order: Mutex<()>,
    pub(crate) notice_order: Mutex<()>,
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
            budget: Budget::new(welcome.command_budget, welcome.notice_budget),
            stop_requests: StopRequests::default(),
            store,
            hello,
            welcome,
        }
    }

    pub(crate) fn close(&self) {
        self.closed.send_replace(true);
    }

    pub(crate) fn stop_cancel(&self) -> bool {
        self.welcome
            .capabilities
            .contains(&Capability::Known(KnownCapability::StopCancel))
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
        let permit = match message {
            Message::Command(command) => self.reserve(command.budget_class()).await?,
            _ => None,
        };
        self.send_reserved(message, permit).await
    }

    pub(crate) async fn reserve_command(&self) -> Result<Option<Permit<'_>>, Error> {
        self.reserve(Some(CommandClass::Ordinary)).await
    }

    pub(crate) async fn reserve(
        &self,
        class: Option<CommandClass>,
    ) -> Result<Option<Permit<'_>>, Error> {
        let class = match class {
            Some(CommandClass::Notice) if self.welcome.notice_budget.is_none() => {
                CommandClass::Ordinary
            }
            Some(class) => class,
            None => return Ok(None),
        };
        let active = match class {
            CommandClass::Ordinary => self.welcome.command_budget.is_some(),
            CommandClass::Notice => self.welcome.notice_budget.is_some(),
        };
        if active {
            self.while_open(self.budget.reserve(class)).await?.map(Some)
        } else {
            Ok(None)
        }
    }

    pub(crate) fn renew_commands(&self, grant: CommandBudget) -> Result<(), Error> {
        if (self.welcome.command_budget.is_none() && self.welcome.notice_budget.is_none())
            || (self.welcome.command_budget.is_none() && grant.commands != Count::ZERO)
            || (self.welcome.notice_budget.is_none() && grant.notices.is_some())
        {
            return Err(Error::UnexpectedMessage);
        }
        self.budget.renew(grant)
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
