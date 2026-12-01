//! Account for grants and commands reserved for an in-progress send.

use runner_protocol::command_budget::{CommandBudget, CommandClass};
use runner_protocol::wire::Count;
use tokio::sync::watch;

use crate::error::Error;

pub(crate) struct Budget(watch::Sender<Credits>);

struct Credits {
    commands: Allowance,
    notices: Allowance,
}

struct Allowance {
    available: u64,
    reserved: u64,
}

impl Budget {
    pub(crate) fn new(commands: Option<Count>, notices: Option<Count>) -> Self {
        Self(watch::Sender::new(Credits {
            commands: Allowance::new(commands),
            notices: Allowance::new(notices),
        }))
    }

    pub(crate) fn renew(&self, grant: CommandBudget) -> Result<(), Error> {
        let commands = grant.commands.get();
        let notices = grant.notices.unwrap_or(Count::ZERO).get();
        if commands == 0 && notices == 0 {
            return Err(Error::InvalidCommandBudget);
        }
        if self.0.send_if_modified(|credits| {
            if !credits.commands.can_add(commands) || !credits.notices.can_add(notices) {
                return false;
            }
            credits.commands.available += commands;
            credits.notices.available += notices;
            true
        }) {
            Ok(())
        } else {
            Err(Error::InvalidCommandBudget)
        }
    }

    pub(crate) async fn reserve(&self, class: CommandClass) -> Result<Permit<'_>, Error> {
        let mut changed = self.0.subscribe();
        loop {
            drop(
                changed
                    .wait_for(|credits| credits.allowance(class).available > 0)
                    .await
                    .or(Err(Error::Closed))?,
            );
            if self.0.send_if_modified(|credits| {
                let credits = credits.allowance_mut(class);
                if credits.available == 0 {
                    return false;
                }
                credits.available -= 1;
                credits.reserved += 1;
                true
            }) {
                return Ok(Permit {
                    budget: self,
                    class,
                    spent: false,
                });
            }
        }
    }
}

impl Credits {
    fn allowance(&self, class: CommandClass) -> &Allowance {
        match class {
            CommandClass::Ordinary => &self.commands,
            CommandClass::Notice => &self.notices,
        }
    }

    fn allowance_mut(&mut self, class: CommandClass) -> &mut Allowance {
        match class {
            CommandClass::Ordinary => &mut self.commands,
            CommandClass::Notice => &mut self.notices,
        }
    }
}

impl Allowance {
    fn new(initial: Option<Count>) -> Self {
        Self {
            available: initial.unwrap_or(Count::ZERO).get(),
            reserved: 0,
        }
    }

    fn can_add(&self, count: u64) -> bool {
        (self.available + self.reserved)
            .checked_add(count)
            .is_some()
    }
}

pub(crate) struct Permit<'a> {
    budget: &'a Budget,
    class: CommandClass,
    spent: bool,
}

impl Permit<'_> {
    pub(crate) fn spend(mut self) {
        self.spent = true;
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.budget.0.send_if_modified(|credits| {
            let credits = credits.allowance_mut(self.class);
            credits.reserved -= 1;
            if !self.spent {
                credits.available += 1;
            }
            !self.spent
        });
    }
}
