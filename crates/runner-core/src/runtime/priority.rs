//! Keep Stop signals available from command receipt through worker exit.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::credentials::TurnCredential;
use runner_protocol::handshake::AgentOffer;
use runner_protocol::ids::{CommandId, MessageId, ThreadId, TurnId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{Agent, McpServer, TurnCommand, TurnControl};
use tokio::sync::watch;

use crate::error::Error;
use crate::link::{CommandPermit, IncomingCommand, command_id};

use super::Shared;
use super::revocation::bearer;

const MIN_MCP_SECRET_SCALARS: usize = 8;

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
    command_id: CommandId,
    message_id: MessageId,
    agent: Agent,
    credential: TurnCredential,
    offers: Arc<[AgentOffer]>,
    _turn_pin: Arc<()>,
}

impl Shared {
    pub(crate) fn should_queue(
        &self,
        input: &IncomingCommand,
        admit: impl FnOnce() -> Result<CommandPermit, Error>,
    ) -> Result<Option<CommandPermit>, Error> {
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
        let permit = if let Some(id) = id {
            let mut tracked = self.commands.0.lock().or(Err(Error::Task))?;
            if tracked.seen.contains(id) {
                return Ok(None);
            }
            let permit = admit()?;
            tracked.seen.insert(id.clone());
            if let Some(stop) = input.stop() {
                tracked
                    .queued_stops
                    .insert(id.clone(), (stop.thread_id.clone(), stop.turn_id.clone()));
            }
            permit
        } else {
            admit()?
        };
        if let IncomingCommand::Valid(command) = input
            && let Command::Builtin(command) = &**command
            && self.answer_tool(command)?
        {
            return Ok(None);
        }
        Ok(Some(permit))
    }

    fn register_turn_secrets(&self, command: &TurnCommand) -> Result<(), Error> {
        let filter = &self.services.filter;
        if let Some(credential) = command.credential.gateway() {
            filter.register_token(&credential.token)?;
        }
        for server in command
            .mcp_servers
            .iter()
            .flatten()
            .map(|(_, server)| server)
        {
            let secrets = match server {
                McpServer::Stdio { env, .. } => env,
                McpServer::Http { headers, .. } => headers,
            };
            for value in secrets.values() {
                if value.expose().chars().count() >= MIN_MCP_SECRET_SCALARS {
                    filter.register_secret(value)?;
                }
            }
        }
        Ok(())
    }
}

impl Commands {
    pub(crate) fn track_pending(
        &self,
        command: &TurnCommand,
        offers: Arc<[AgentOffer]>,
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
            command_id: command.command_id.clone(),
            message_id: command.message.id.clone(),
            agent: command.choice.agent,
            credential: command.credential.clone(),
            offers,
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
        if shared
            .admit_turn(
                &turn,
                &self.command_id,
                &self.message_id,
                self.agent,
                &self.credential,
                &self.offers,
            )
            .await?
        {
            shared
                .finish_pending_stop(turn, bearer(&self.credential))
                .await?;
        }
        Ok(())
    }
}
