//! Deduplicate input at receipt and signal Stop before entering the work queue.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::ids::{CommandId, ThreadId, TurnId};
use runner_protocol::turn_events::TurnContext;
use tokio::sync::watch;

use crate::error::Error;
use crate::link::{IncomingCommand, command_id};

use super::Shared;

type TurnKey = (ThreadId, TurnId);

#[derive(Default)]
pub(crate) struct Commands(Mutex<Tracked>);

#[derive(Default)]
struct Tracked {
    seen: BTreeSet<CommandId>,
    stopped: BTreeSet<TurnKey>,
    active: BTreeMap<TurnKey, watch::Sender<bool>>,
}

impl Shared {
    pub(crate) fn receive_command(&self, input: &IncomingCommand) -> Result<bool, Error> {
        let filter = &self.services.filter;
        let (id, stop) = match input {
            IncomingCommand::Valid(command) => {
                let stop = match &**command {
                    Command::Builtin(BuiltinCommand::Turn(turn)) => {
                        self.register_turn_secrets(turn)?;
                        None
                    }
                    Command::Builtin(BuiltinCommand::SecretGrant(grant)) => {
                        for secret in grant.values.values() {
                            filter.register_secret(secret)?;
                        }
                        None
                    }
                    Command::Builtin(BuiltinCommand::Stop(stop))
                        if filter.identity(stop.thread_id.as_str()).is_ok()
                            && filter.identity(stop.turn_id.as_str()).is_ok() =>
                    {
                        Some((stop.thread_id.clone(), stop.turn_id.clone()))
                    }
                    _ => None,
                };
                (Some(command_id(command)), stop)
            }
            IncomingCommand::MalformedTurn(turn) => {
                if let Some(token) = &turn.token {
                    filter.register_token(token)?;
                }
                (turn.command_id.as_ref(), None)
            }
            IncomingCommand::Invalid => (None, None),
        };
        let mut tracked = self.commands.0.lock().or(Err(Error::Task))?;
        if id.is_some_and(|id| !tracked.seen.insert(id.clone())) {
            return Ok(false);
        }
        if let Some(turn) = stop {
            if let Some(active) = tracked.active.get(&turn) {
                active.send_replace(true);
            }
            tracked.stopped.insert(turn);
        }
        Ok(true)
    }
}

impl Commands {
    pub(super) fn watch(
        &self,
        turn: &TurnContext,
    ) -> Result<(watch::Sender<bool>, watch::Receiver<bool>), Error> {
        let mut tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (turn.thread_id.clone(), turn.turn_id.clone());
        let (sender, receiver) = watch::channel(tracked.stopped.contains(&key));
        tracked.active.insert(key, sender.clone());
        Ok((sender, receiver))
    }

    pub(super) fn resolved(&self, turn: &TurnContext) -> Result<(), Error> {
        let mut tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (turn.thread_id.clone(), turn.turn_id.clone());
        tracked.active.remove(&key);
        tracked.stopped.remove(&key);
        Ok(())
    }
}
