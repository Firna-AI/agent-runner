//! Keep Stop signals available from command receipt through worker exit.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, Weak};

use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::ids::{CommandId, ThreadId, TurnId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::TurnControl;
use tokio::sync::watch;

use crate::error::Error;
use crate::link::{IncomingCommand, command_id};

use super::Shared;

type TurnKey = (ThreadId, TurnId);

pub(crate) type StopSignal = Arc<watch::Sender<bool>>;

#[derive(Clone, Default)]
pub(crate) struct Commands(Arc<Mutex<Tracked>>);

pub(crate) enum Receipt {
    Handled,
    Queue(Option<StopSignal>),
}

#[derive(Default)]
struct Tracked {
    seen: BTreeSet<CommandId>,
    pending: BTreeMap<TurnKey, Weak<watch::Sender<bool>>>,
    active: BTreeMap<TurnKey, watch::Sender<bool>>,
}

impl Shared {
    pub(crate) fn receive_command(&self, input: &IncomingCommand) -> Result<Receipt, Error> {
        let (id, turn) = match input {
            IncomingCommand::Valid(command) => {
                let turn = match &**command {
                    Command::Builtin(BuiltinCommand::Turn(turn)) => {
                        self.register_turn_secrets(turn)?;
                        Some((turn.thread_id.clone(), turn.turn_id.clone()))
                    }
                    _ => None,
                };
                (Some(command_id(command)), turn)
            }
            IncomingCommand::MalformedTurn(turn) => {
                if let Some(token) = &turn.token {
                    self.services.filter.register_token(token)?;
                }
                (turn.command_id.as_ref(), None)
            }
            IncomingCommand::Invalid => (None, None),
        };
        let pending = {
            let mut tracked = self.commands.0.lock().or(Err(Error::Task))?;
            if id.is_some_and(|id| !tracked.seen.insert(id.clone())) {
                return Ok(Receipt::Handled);
            }
            turn.map(|turn| tracked.track_pending(turn))
        };
        if let IncomingCommand::Valid(command) = input
            && let Command::Builtin(command) = &**command
            && self.answer_tool(command)?
        {
            return Ok(Receipt::Handled);
        }
        Ok(Receipt::Queue(pending))
    }
}

impl Commands {
    pub(crate) fn cancel(&self, turn: &TurnContext) -> Result<bool, Error> {
        let tracked = self.0.lock().or(Err(Error::Task))?;
        Ok(tracked.signal(&(turn.thread_id.clone(), turn.turn_id.clone())))
    }

    pub(crate) fn stop(&self, command: &TurnControl) -> Result<bool, Error> {
        let mut tracked = self.0.lock().or(Err(Error::Task))?;
        if tracked.seen.contains(&command.command_id) {
            return Ok(true);
        }
        let found = tracked.signal(&(command.thread_id.clone(), command.turn_id.clone()));
        if found {
            tracked.seen.insert(command.command_id.clone());
        }
        Ok(found)
    }

    pub(super) fn pending_stopped(&self, turn: &TurnContext) -> Result<bool, Error> {
        let tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (turn.thread_id.clone(), turn.turn_id.clone());
        Ok(tracked
            .pending(&key)
            .is_some_and(|pending| *pending.borrow()))
    }

    pub(super) fn watch(
        &self,
        turn: &TurnContext,
    ) -> Result<(watch::Sender<bool>, watch::Receiver<bool>), Error> {
        let mut tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (turn.thread_id.clone(), turn.turn_id.clone());
        let sender = tracked
            .pending(&key)
            .map_or_else(|| watch::Sender::new(false), |pending| (*pending).clone());
        tracked.active.insert(key, sender.clone());
        let receiver = sender.subscribe();
        Ok((sender, receiver))
    }

    pub(super) fn resolved(&self, turn: &TurnContext) -> Result<(), Error> {
        let mut tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (turn.thread_id.clone(), turn.turn_id.clone());
        tracked.active.remove(&key);
        Ok(())
    }
}

impl Tracked {
    fn pending(&self, key: &TurnKey) -> Option<StopSignal> {
        self.pending.get(key).and_then(Weak::upgrade)
    }

    fn track_pending(&mut self, key: TurnKey) -> StopSignal {
        self.pending.retain(|_, pending| pending.strong_count() > 0);
        let slot = self.pending.entry(key).or_default();
        if let Some(pending) = slot.upgrade() {
            return pending;
        }
        let pending = Arc::new(watch::Sender::new(false));
        *slot = Arc::downgrade(&pending);
        pending
    }

    fn signal(&self, key: &TurnKey) -> bool {
        if let Some(active) = self.active.get(key) {
            active.send_replace(true);
        } else if let Some(pending) = self.pending(key) {
            pending.send_replace(true);
        } else {
            return false;
        }
        true
    }
}
