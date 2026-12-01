//! Keep command space shared by queued work and successive connections.

use std::future::pending;
use std::sync::Arc;

use runner_protocol::codec::Message;
use runner_protocol::command_budget::{CommandBudget as Grant, CommandClass};
use runner_protocol::wire::Count;
use runner_transport::Transport;
use tokio::sync::{mpsc, watch};

use crate::error::Error;

use super::negotiation::{Negotiated, PendingReply};

const QUEUE_CAPACITY: u32 = 32;
const NOTICE_CAPACITY: u32 = 32;

pub(crate) struct CommandBudget(watch::Sender<Space>);

struct Space {
    commands: Allowance,
    notices: Allowance,
}

struct Allowance {
    available: u32,
    granted: u32,
}

impl Default for CommandBudget {
    fn default() -> Self {
        Self(watch::Sender::new(Space {
            commands: Allowance::new(QUEUE_CAPACITY),
            notices: Allowance::new(NOTICE_CAPACITY),
        }))
    }
}

impl CommandBudget {
    pub(super) fn offer(&self) -> Result<(Count, Count), Error> {
        let mut offer = (0, 0);
        self.0.send_modify(|space| {
            offer = (space.commands.offer(), space.notices.offer());
        });
        Ok((Count::new(offer.0.into())?, Count::new(offer.1.into())?))
    }

    pub(super) fn admit(
        &self,
        class: Option<CommandClass>,
        renews: bool,
    ) -> Result<CommandPermit, Error> {
        let Some(class) = class else {
            return Ok(CommandPermit::default());
        };
        if !self.0.send_if_modified(|space| {
            let space = space.allowance(class);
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
            _slot: Some(Arc::new(Slot(self.0.clone(), class))),
        })
    }

    async fn grant(&self, negotiated: &Negotiated) -> Result<Grant, Error> {
        let mut changed = self.0.subscribe();
        drop(
            changed
                .wait_for(|space| {
                    (negotiated.renews_commands && space.commands.has_grant())
                        || (negotiated.renews_notices && space.notices.has_grant())
                })
                .await
                .or(Err(Error::Task))?,
        );
        let mut grant = (0, 0);
        self.0.send_modify(|space| {
            grant = (
                space.commands.grant(negotiated.renews_commands),
                space.notices.grant(negotiated.renews_notices),
            );
        });
        Ok(Grant {
            commands: Count::new(grant.0.into())?,
            notices: negotiated
                .renews_notices
                .then(|| Count::new(grant.1.into()))
                .transpose()?,
        })
    }

    pub(super) async fn outbound(
        &self,
        negotiated: &Negotiated,
        replies: &mut mpsc::Receiver<PendingReply>,
    ) -> Result<Outbound, Error> {
        tokio::select! {
            biased;
            grant = self.grant(negotiated), if negotiated.renews_commands || negotiated.renews_notices => Ok(Outbound::Grant(grant?)),
            Some(reply) = replies.recv() => Ok(Outbound::Reply(reply)),
            else => pending().await,
        }
    }
}

impl Space {
    fn allowance(&mut self, class: CommandClass) -> &mut Allowance {
        match class {
            CommandClass::Ordinary => &mut self.commands,
            CommandClass::Notice => &mut self.notices,
        }
    }
}

impl Allowance {
    fn new(capacity: u32) -> Self {
        Self {
            available: capacity,
            granted: 0,
        }
    }

    fn offer(&mut self) -> u32 {
        self.granted = self.available;
        self.granted
    }

    fn has_grant(&self) -> bool {
        self.available > self.granted
    }

    fn grant(&mut self, renews: bool) -> u32 {
        if !renews || !self.has_grant() {
            return 0;
        }
        let count = self.available - self.granted;
        self.granted = self.available;
        count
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

struct Slot(watch::Sender<Space>, CommandClass);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0
            .send_modify(|space| space.allowance(self.1).available += 1);
    }
}
