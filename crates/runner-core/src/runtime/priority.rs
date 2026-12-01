//! Keep Stop signals available from command receipt through worker exit.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::ids::{CommandId, ThreadId, TurnId};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{TurnCommand, TurnControl};
use tokio::sync::watch;

use crate::error::Error;
use crate::link::{IncomingCommand, command_id};

use super::Shared;

type TurnKey = (ThreadId, TurnId);

#[derive(Clone, Default)]
pub(crate) struct Commands(Arc<Mutex<Tracked>>);

#[derive(Default)]
struct Tracked {
    seen: BTreeSet<CommandId>,
    queued_stops: BTreeMap<CommandId, TurnKey>,
    turns: BTreeMap<TurnKey, TrackedTurn>,
}

struct TrackedTurn {
    stop: watch::Sender<bool>,
    pending: Option<PendingTurn>,
    running: bool,
}

pub(super) struct PendingTurn {
    queued: usize,
    gateway: String,
    token: SensitiveString,
    _turn_pin: Arc<()>,
}

impl Shared {
    pub(crate) fn should_queue(&self, input: &IncomingCommand) -> Result<bool, Error> {
        let id = match input {
            IncomingCommand::Valid(command) => {
                if let Command::Builtin(BuiltinCommand::Turn(turn)) = &**command {
                    self.register_turn_secrets(turn)?;
                }
                Some(command_id(command))
            }
            IncomingCommand::MalformedTurn(turn) => {
                if let Some(token) = &turn.token {
                    self.services.filter.register_token(token)?;
                }
                turn.command_id.as_ref()
            }
            IncomingCommand::Invalid => None,
        };
        if let Some(id) = id {
            let mut tracked = self.commands.0.lock().or(Err(Error::Task))?;
            if !tracked.seen.insert(id.clone()) {
                return Ok(false);
            }
            if let Some(stop) = input.stop() {
                tracked
                    .queued_stops
                    .insert(id.clone(), (stop.thread_id.clone(), stop.turn_id.clone()));
            }
        }
        if let IncomingCommand::Valid(command) = input
            && let Command::Builtin(command) = &**command
            && self.answer_tool(command)?
        {
            return Ok(false);
        }
        Ok(true)
    }
}

impl Commands {
    pub(crate) fn track_pending(
        &self,
        command: &TurnCommand,
        turn_pin: Arc<()>,
    ) -> Result<watch::Receiver<bool>, Error> {
        let mut tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (command.thread_id.clone(), command.turn_id.clone());
        let turn = tracked.turns.entry(key).or_insert_with(|| TrackedTurn {
            stop: watch::Sender::new(false),
            pending: None,
            running: false,
        });
        let pending = turn.pending.get_or_insert_with(|| PendingTurn {
            queued: 0,
            gateway: command.credential.gateway_url.clone(),
            token: command.credential.token.clone(),
            _turn_pin: turn_pin,
        });
        pending.queued += 1;
        Ok(turn.stop.subscribe())
    }

    pub(crate) fn stop(&self, command: &TurnControl) -> Result<bool, Error> {
        let mut tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (command.thread_id.clone(), command.turn_id.clone());
        let duplicate = tracked.seen.contains(&command.command_id);
        if duplicate && tracked.queued_stops.get(&command.command_id) != Some(&key) {
            return Ok(true);
        }
        let Some(turn) = tracked.turns.get(&key) else {
            return Ok(false);
        };
        turn.stop.send_replace(true);
        if duplicate {
            tracked.queued_stops.remove(&command.command_id);
        } else {
            tracked.seen.insert(command.command_id.clone());
        }
        Ok(true)
    }

    pub(super) fn stop_dispatched(&self, id: &CommandId) -> Result<(), Error> {
        self.0.lock().or(Err(Error::Task))?.queued_stops.remove(id);
        Ok(())
    }

    pub(super) fn pending_stopped(&self, turn: &TurnContext) -> Result<bool, Error> {
        let tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (turn.thread_id.clone(), turn.turn_id.clone());
        Ok(tracked
            .turns
            .get(&key)
            .is_some_and(|turn| *turn.stop.borrow()))
    }

    pub(super) fn dispatched(
        &self,
        turn: &TurnContext,
        starting: bool,
    ) -> Result<Option<watch::Receiver<bool>>, Error> {
        let mut tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (turn.thread_id.clone(), turn.turn_id.clone());
        let Entry::Occupied(mut entry) = tracked.turns.entry(key) else {
            return Err(Error::Task);
        };
        let turn = entry.get_mut();
        let pending = turn.pending.as_mut().ok_or(Error::Task)?;
        pending.queued -= 1;
        if pending.queued == 0 {
            turn.pending = None;
        }
        if starting {
            turn.running = true;
            return Ok(Some(turn.stop.subscribe()));
        }
        if !turn.running && turn.pending.is_none() {
            entry.remove();
        }
        Ok(None)
    }

    pub(super) fn resolved(&self, turn: &TurnContext) -> Result<(), Error> {
        let mut tracked = self.0.lock().or(Err(Error::Task))?;
        let key = (turn.thread_id.clone(), turn.turn_id.clone());
        if let Entry::Occupied(mut entry) = tracked.turns.entry(key) {
            if entry.get().pending.is_none() {
                entry.remove();
            } else {
                entry.get_mut().running = false;
            }
        }
        Ok(())
    }

    pub(super) fn shutdown(&self) -> Result<Vec<(TurnContext, PendingTurn)>, Error> {
        let turns = {
            let mut tracked = self.0.lock().or(Err(Error::Task))?;
            tracked.queued_stops.clear();
            std::mem::take(&mut tracked.turns)
        };
        let mut stopped = Vec::new();
        for ((thread_id, turn_id), turn) in turns {
            if *turn.stop.borrow()
                && let Some(pending) = turn.pending
            {
                stopped.push((TurnContext { thread_id, turn_id }, pending));
            }
            if turn.running {
                turn.stop.send_replace(true);
            }
        }
        Ok(stopped)
    }
}

impl PendingTurn {
    pub(super) async fn finish(self, shared: &Shared, turn: TurnContext) -> Result<(), Error> {
        if shared.check_turn(&turn).is_err()
            || shared.read_only(&turn.thread_id).await?
            || !shared.check_end_identity(&turn).await?
        {
            return Ok(());
        }
        shared
            .finish_pending_stop(turn, (&self.gateway, &self.token))
            .await
    }
}
