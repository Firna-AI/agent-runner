//! Account for grants and commands reserved for an in-progress send.

use runner_protocol::wire::{Count, PositiveCount};
use tokio::sync::watch;

use crate::error::Error;

pub(crate) struct Budget(watch::Sender<Credits>);

struct Credits {
    available: u64,
    reserved: u64,
}

impl Budget {
    pub(crate) fn new(initial: Count) -> Self {
        Self(watch::Sender::new(Credits {
            available: initial.get(),
            reserved: 0,
        }))
    }

    pub(crate) fn renew(&self, commands: PositiveCount) -> Result<(), Error> {
        if self.0.send_if_modified(|credits| {
            if (credits.available + credits.reserved)
                .checked_add(commands.get())
                .is_none()
            {
                return false;
            }
            credits.available += commands.get();
            true
        }) {
            Ok(())
        } else {
            Err(Error::InvalidCommandBudget)
        }
    }

    pub(crate) async fn reserve(&self) -> Result<Permit<'_>, Error> {
        let mut changed = self.0.subscribe();
        loop {
            drop(
                changed
                    .wait_for(|credits| credits.available > 0)
                    .await
                    .or(Err(Error::Closed))?,
            );
            if self.0.send_if_modified(|credits| {
                if credits.available == 0 {
                    return false;
                }
                credits.available -= 1;
                credits.reserved += 1;
                true
            }) {
                return Ok(Permit {
                    budget: self,
                    spent: false,
                });
            }
        }
    }
}

pub(crate) struct Permit<'a> {
    budget: &'a Budget,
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
            credits.reserved -= 1;
            if !self.spent {
                credits.available += 1;
            }
            !self.spent
        });
    }
}
