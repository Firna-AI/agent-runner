//! Carry file command data, including message admission, through ordered work.

use std::sync::Arc;

use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::handshake::KnownCapability;
use runner_protocol::ids::ThreadId;
use runner_protocol::turn_events::TurnContext;
use tokio::sync::watch;

use crate::error::Error;
use crate::link::{CommandPermit, IncomingCommand, Negotiated};
use crate::runtime::StopSignal;

use super::super::Shared;
use super::super::engine::Engine;
use super::super::file_input::ReservedMessage;
use super::super::update_jobs::ServiceJobs;
use super::{FileInputs, ResolvedAttachments};

pub(super) struct Input {
    pub(super) command: IncomingCommand,
    pub(super) guards: Vec<Arc<()>>,
    pub(super) negotiated: Arc<Negotiated>,
    pub(super) reservation: Option<ReservedMessage>,
    pub(super) permit: CommandPermit,
    pub(super) pending_stop: Option<StopSignal>,
    pub(super) active_stop: Option<watch::Receiver<bool>>,
}

impl Input {
    pub(super) async fn dispatch(
        self,
        engine: &mut Engine,
        jobs: &ServiceJobs,
        attachments: ResolvedAttachments,
    ) -> Result<(), Error> {
        let _guards = self.guards;
        let _pending_stop = self.pending_stop;
        engine
            .command(
                self.command,
                self.negotiated,
                jobs,
                FileInputs {
                    attachments,
                    reservation: self.reservation,
                    permit: self.permit,
                },
            )
            .await
    }

    pub(super) fn builtin(&self) -> Option<&BuiltinCommand> {
        match &self.command {
            IncomingCommand::Valid(command) => match &**command {
                Command::Builtin(builtin) => Some(builtin),
                Command::Extension(_) => None,
            },
            _ => None,
        }
    }

    pub(super) fn thread(&self) -> Option<&ThreadId> {
        if let IncomingCommand::MalformedTurn(turn) = &self.command {
            return Some(&turn.turn.thread_id);
        }
        match self.builtin()? {
            BuiltinCommand::AttachmentPut(command) => Some(&command.thread_id),
            BuiltinCommand::Turn(command) => Some(&command.thread_id),
            BuiltinCommand::Message(command) => Some(&command.thread_id),
            BuiltinCommand::Interrupt(command) => Some(&command.thread_id),
            BuiltinCommand::Stop(command) => Some(&command.thread_id),
            BuiltinCommand::Notice(command) => Some(&command.thread_id),
            BuiltinCommand::Settings(command) => Some(&command.thread_id),
            _ => None,
        }
    }

    pub(super) async fn resolve(&self, shared: &Shared, turn: &TurnContext) -> ResolvedAttachments {
        let ids = match self.builtin()? {
            BuiltinCommand::Turn(command) => command.attachments.as_deref(),
            BuiltinCommand::Message(command) => command.attachments.as_deref(),
            _ => None,
        }?;
        if !self
            .negotiated
            .capabilities
            .contains(&KnownCapability::Attachments)
            || shared.check_turn(turn).is_err()
            || shared.journal.inspect(|state| state.is_ended(turn)).await
        {
            return None;
        }
        shared
            .services
            .files
            .operations()
            .attachments(&turn.thread_id, ids)
            .await
            .ok()
            .filter(|files| files.len() == ids.len())
    }
}
