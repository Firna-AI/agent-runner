//! Keep command space shared by queued work and successive connections.

use std::future::pending;
use std::sync::Arc;

use runner_protocol::codec::Message;
use runner_protocol::command_budget::{CommandBudget as Grant, CommandClass};
use runner_protocol::stop::StopCancelResult;
use runner_protocol::wire::Count;
use runner_transport::Transport;
use tokio::sync::watch;

use crate::error::Error;

use super::negotiation::{Negotiated, PendingReply, Replies};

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
            offer = (space.command_space(false), space.notices.available);
            space.commands.granted = offer.0;
            space.notices.granted = offer.1;
        });
        Ok((Count::new(offer.0.into())?, Count::new(offer.1.into())?))
    }

    pub(super) fn admit(
        &self,
        class: Option<CommandClass>,
        credit: Option<CommandClass>,
    ) -> Result<CommandPermit, Error> {
        let Some(class) = class else {
            return Ok(CommandPermit::default());
        };
        if !self.0.send_if_modified(|space| {
            if space.allowance(class).available == 0
                || credit.is_some_and(|credit| space.allowance(credit).granted == 0)
            {
                return false;
            }
            space.allowance(class).available -= 1;
            if let Some(credit) = credit {
                space.allowance(credit).granted -= 1;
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
                    (negotiated.renews_commands
                        && space.command_space(negotiated.renews_notices) > space.commands.granted)
                        || (negotiated.renews_notices
                            && space.notices.available > space.notices.granted)
                })
                .await
                .or(Err(Error::Task))?,
        );
        let mut grant = (0, 0);
        self.0.send_modify(|space| {
            grant = (
                space.commands.grant(
                    space.command_space(negotiated.renews_notices),
                    negotiated.renews_commands,
                ),
                space
                    .notices
                    .grant(space.notices.available, negotiated.renews_notices),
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
        replies: &mut Replies,
    ) -> Result<Outbound, Error> {
        tokio::select! {
            biased;
            Some(result) = replies.stops.recv() => Ok(Outbound::Stop(result)),
            grant = self.grant(negotiated), if negotiated.renews_commands || negotiated.renews_notices => Ok(Outbound::Grant(grant?)),
            Some(reply) = replies.commands.recv() => Ok(Outbound::Reply(reply)),
            else => pending().await,
        }
    }
}

impl Space {
    fn command_space(&self, separate_notices: bool) -> u32 {
        if separate_notices {
            self.commands.available
        } else {
            self.commands
                .available
                .saturating_sub(NOTICE_CAPACITY - self.notices.available)
        }
    }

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

    fn grant(&mut self, available: u32, renews: bool) -> u32 {
        if !renews || available <= self.granted {
            return 0;
        }
        let count = available - self.granted;
        self.granted = available;
        count
    }
}

pub(super) enum Outbound {
    Grant(Grant),
    Reply(PendingReply),
    Stop(StopCancelResult),
}

impl Outbound {
    pub(super) async fn send(self, transport: &dyn Transport) -> Result<(), Error> {
        match self {
            Self::Grant(grant) => Ok(transport.send(&Message::CommandBudget(grant)).await?),
            Self::Reply(reply) => reply.send(transport).await,
            Self::Stop(result) => Ok(transport.send(&Message::StopCancelResult(result)).await?),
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
