//! Serialize closing decisions with steering admission and track undelivered messages.

use std::sync::Mutex;

use runner_protocol::ids::CommandId;
use runner_protocol::turn_events::TurnContext;
use tokio::sync::{mpsc, watch};

use crate::error::Error;
use crate::link::CommandPermit;
use crate::services::FileCheckpoint;

use super::Shared;
use super::end::End;
use super::steering::Steered;

pub(super) struct Intake {
    commands: mpsc::UnboundedSender<Steered>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    phase: Phase,
    undelivered: Vec<(CommandId, CommandPermit)>,
}

#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Open,
    Closing,
    Ended,
}

impl Intake {
    pub(super) fn new(commands: mpsc::UnboundedSender<Steered>) -> Self {
        Self {
            commands,
            state: Mutex::default(),
        }
    }

    pub(super) fn submit(
        &self,
        work: Steered,
        started: bool,
        stopping: bool,
    ) -> Result<bool, Error> {
        let mut state = self.state.lock().or(Err(Error::Task))?;
        if state.phase == Phase::Ended {
            return Ok(false);
        }
        if stopping {
            state.phase = Phase::Closing;
        }
        if state.phase == Phase::Closing {
            if let Some(id) = work.warning_id().cloned() {
                state.undelivered.push((id, work.permit));
            }
            return Ok(true);
        }
        let message = work
            .is_message()
            .then(|| (work.command_id.clone(), work.permit.clone()));
        if started && self.commands.send(work).is_ok() {
            state.undelivered.extend(message);
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn delivered(&self, command: &CommandId) -> Result<(), Error> {
        self.state
            .lock()
            .or(Err(Error::Task))?
            .undelivered
            .retain(|(id, _)| id != command);
        Ok(())
    }

    pub(super) fn restore(
        &self,
        mut commands: Vec<(CommandId, CommandPermit)>,
    ) -> Result<(), Error> {
        let mut state = self.state.lock().or(Err(Error::Task))?;
        commands.append(&mut state.undelivered);
        state.undelivered = commands;
        Ok(())
    }

    pub(super) fn reserve_message(
        &self,
        command: &CommandId,
        started: bool,
        stopping: bool,
        permit: &CommandPermit,
    ) -> Result<bool, Error> {
        let mut state = self.state.lock().or(Err(Error::Task))?;
        if state.phase == Phase::Ended {
            return Ok(false);
        }
        if stopping {
            state.phase = Phase::Closing;
        }
        if state.phase == Phase::Open && !started {
            return Ok(false);
        }
        state.undelivered.push((command.clone(), permit.clone()));
        Ok(true)
    }

    pub(super) fn complete_reserved_message(
        &self,
        work: Steered,
        stopping: bool,
    ) -> Result<(), Error> {
        let state = self.state.lock().or(Err(Error::Task))?;
        if state.phase == Phase::Open && !stopping {
            let _ = self.commands.send(work);
        }
        Ok(())
    }

    pub(super) fn close_if_idle(&self) -> Result<bool, Error> {
        let mut state = self.state.lock().or(Err(Error::Task))?;
        if state.phase == Phase::Open && !state.undelivered.is_empty() {
            return Ok(false);
        }
        state.phase = Phase::Closing;
        Ok(true)
    }

    pub(super) fn close(&self) -> Result<(), Error> {
        self.state.lock().or(Err(Error::Task))?.phase = Phase::Closing;
        Ok(())
    }

    pub(super) async fn finish(
        &self,
        shared: &Shared,
        turn: TurnContext,
        end: End,
        checkpoint: Option<Box<dyn FileCheckpoint>>,
        stop: watch::Receiver<bool>,
    ) -> Result<(), Error> {
        self.close()?;
        shared.finish(turn, end, checkpoint, Some(stop)).await?;
        let commands = {
            let mut state = self.state.lock().or(Err(Error::Task))?;
            state.phase = Phase::Ended;
            std::mem::take(&mut state.undelivered)
        };
        for (command, _permit) in commands {
            shared.not_running(command).await?;
        }
        Ok(())
    }
}
