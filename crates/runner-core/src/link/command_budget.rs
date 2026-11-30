//! Keep command space shared by queued work and successive connections.

use std::future::pending;
use std::sync::Arc;

use runner_protocol::codec::Message;
use runner_protocol::command_budget::CommandBudget as Grant;
use runner_protocol::wire::{Count, PositiveCount};
use runner_transport::Transport;
use tokio::sync::{mpsc, watch};

use crate::error::Error;

use super::command::IncomingCommand;
use super::negotiation::PendingReply;

const QUEUE_CAPACITY: u32 = 32;

pub(crate) struct CommandBudget(watch::Sender<Space>);

struct Space {
    available: u32,
    granted: u32,
}

impl Default for CommandBudget {
    fn default() -> Self {
        Self(watch::Sender::new(Space {
            available: QUEUE_CAPACITY,
            granted: 0,
        }))
    }
}

impl CommandBudget {
    pub(super) fn offer(&self) -> Result<Count, Error> {
        let mut offer = 0;
        self.0.send_modify(|space| {
            space.granted = space.available;
            offer = space.available;
        });
        Ok(Count::new(offer.into())?)
    }

    pub(super) fn admit(
        &self,
        command: &IncomingCommand,
        renews: bool,
    ) -> Result<CommandPermit, Error> {
        if !command.uses_command_budget() {
            return Ok(CommandPermit::default());
        }
        if !self.0.send_if_modified(|space| {
            if space.available == 0 || (renews && space.granted == 0) {
                return false;
            }
            space.available -= 1;
            if renews {
                space.granted -= 1;
            }
            true
        }) {
            return Err(Error::CommandBudget);
        }
        Ok(CommandPermit {
            _slot: Some(Arc::new(Slot(self.0.clone()))),
        })
    }

    async fn grant(&self) -> Result<Grant, Error> {
        let mut changed = self.0.subscribe();
        drop(
            changed
                .wait_for(|space| space.available > space.granted)
                .await
                .or(Err(Error::Task))?,
        );
        let mut commands = 0;
        self.0.send_modify(|space| {
            commands = space.available - space.granted;
            space.granted = space.available;
        });
        Ok(Grant {
            commands: PositiveCount::new(commands.into())?,
        })
    }

    pub(super) async fn outbound(
        &self,
        renews: bool,
        replies: &mut mpsc::Receiver<PendingReply>,
    ) -> Result<Outbound, Error> {
        tokio::select! {
            biased;
            grant = self.grant(), if renews => Ok(Outbound::Grant(grant?)),
            Some(reply) = replies.recv() => Ok(Outbound::Reply(reply)),
            else => pending().await,
        }
    }
}

pub(super) enum Outbound {
    Grant(Grant),
    Reply(PendingReply),
}

impl Outbound {
    pub(super) async fn send(self, transport: &dyn Transport) -> Result<(), Error> {
        match self {
            Self::Grant(grant) => Ok(transport.send(&Message::CommandBudget(grant)).await?),
            Self::Reply(reply) => reply.send(transport).await,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct CommandPermit {
    _slot: Option<Arc<Slot>>,
}

struct Slot(watch::Sender<Space>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.send_modify(|space| space.available += 1);
    }
}
