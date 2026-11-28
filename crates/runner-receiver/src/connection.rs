//! Shared transport lifetime and cancellation for an accepted connection.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Weak};

use runner_protocol::codec::Message;
use runner_protocol::handshake::{Hello, Welcome};
use runner_protocol::ids::ThreadId;
use runner_transport::{Frame, Transport, error};
use tokio::sync::{Mutex, OwnedMutexGuard, watch};

use crate::error::Error;
use crate::store::RunnerStore;

pub(crate) struct Connection {
    transport: Box<dyn Transport>,
    closed: watch::Sender<bool>,
    command_order: Mutex<BTreeMap<ThreadId, Weak<Mutex<()>>>>,
    pub(crate) store: Arc<dyn RunnerStore>,
    pub(crate) hello: Arc<Hello>,
    pub(crate) welcome: Arc<Welcome>,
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
            store,
            hello,
            welcome,
        }
    }

    pub(crate) fn close(&self) {
        self.closed.send_replace(true);
    }

    pub(crate) async fn lock_thread_commands(&self, thread: &ThreadId) -> OwnedMutexGuard<()> {
        let order = {
            let mut orders = self.command_order.lock().await;
            if let Some(order) = orders.get(thread).and_then(Weak::upgrade) {
                order
            } else {
                orders.retain(|_, order| order.strong_count() > 0);
                let order = Arc::new(Mutex::new(()));
                orders.insert(thread.clone(), Arc::downgrade(&order));
                order
            }
        };
        order.lock_owned().await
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
