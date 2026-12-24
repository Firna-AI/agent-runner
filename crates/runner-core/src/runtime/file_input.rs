//! Resolve attachments in protocol command order before handing input to the agent.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use runner_protocol::files::AttachmentPut;
use runner_protocol::handshake::KnownCapability;
use runner_protocol::ids::{AttachmentId, CommandId, MessageId, ThreadId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{Agent, MessageCommand, Notice};
use tokio::sync::watch;

use crate::agent::{AgentInput, AgentStart};
use crate::error::Error;
use crate::file_service::TurnSkills;
use crate::link::{CommandPermit, Negotiated};
use crate::services::FileCheckpoint;
use crate::state::{Change, TurnRecord};

use super::Shared;
use super::engine::Engine;
use super::file_queue::{FileInputs, ResolvedAttachments};
use super::intake::Intake;
use super::steering::{Steered, Steering};

pub(super) struct ReservedMessage {
    intake: Arc<Intake>,
    pub(super) stop: watch::Receiver<bool>,
}

impl Engine {
    pub(super) async fn reserve_file_message(
        &self,
        command: &MessageCommand,
        permit: &CommandPermit,
    ) -> Result<Option<ReservedMessage>, Error> {
        let Some(active) = self
            .active
            .get(&command.thread_id)
            .filter(|active| active.id == command.turn_id)
        else {
            return Ok(None);
        };
        if self
            .shared
            .services
            .filter
            .identity(command.message.id.as_str())
            .is_err()
        {
            return Ok(None);
        }
        let turn = TurnContext {
            thread_id: command.thread_id.clone(),
            turn_id: command.turn_id.clone(),
        };
        let started = self.shared.turn_started(&turn).await;
        let stop = active.stop.clone();
        let reserved =
            active
                .intake
                .reserve_message(&command.command_id, started, *stop.borrow(), permit)?;
        Ok(reserved.then(|| ReservedMessage {
            intake: active.intake.clone(),
            stop,
        }))
    }

    pub(super) async fn file_message(
        &self,
        command: MessageCommand,
        files: FileInputs,
        id: CommandId,
    ) -> Result<(), Error> {
        if self
            .shared
            .services
            .filter
            .identity(command.message.id.as_str())
            .is_err()
        {
            if let Some(reserved) = files.reservation {
                reserved.intake.delivered(&id)?;
            }
            return self.shared.invalid(None).await;
        }
        let work = if missing_attachments(command.attachments.as_deref(), &files.attachments) {
            Steering::AttachmentMissing(command.message.id)
        } else {
            let notices = command.notices.unwrap_or_default();
            Steering::Input(AgentInput {
                message: Some(command.message),
                attachments: files.attachments.unwrap_or_default(),
                notices: self.shared.new_notices(&command.thread_id, notices).await,
                ..Default::default()
            })
        };
        if let Some(reserved) = files.reservation {
            return reserved.intake.complete_reserved_message(
                Steered {
                    command_id: id,
                    work,
                    permit: files.permit,
                },
                *reserved.stop.borrow(),
            );
        }
        self.steer(
            TurnContext {
                thread_id: command.thread_id,
                turn_id: command.turn_id,
            },
            work,
            id,
            files.permit,
        )
        .await
    }
}

impl Shared {
    /// The notes of a command that the thread has not read, with a valid ID.
    pub(super) async fn new_notices(&self, thread: &ThreadId, notices: Vec<Notice>) -> Vec<Notice> {
        if notices.is_empty() {
            return notices;
        }
        let mut notices = self
            .journal
            .inspect(|state| state.unread_notices(thread, notices))
            .await;
        let filter = &self.services.filter;
        notices.retain(|note| filter.identity(note.id.as_str()).is_ok());
        notices
    }

    pub(super) async fn turn_started(&self, turn: &TurnContext) -> bool {
        self.journal
            .inspect(|state| {
                matches!(state.turn(turn), Some(TurnRecord::Open(open)) if open.started_at.is_some())
            })
            .await
    }

    pub(super) async fn turn_checkpoint(
        &self,
        turn: &TurnContext,
    ) -> Option<Box<dyn FileCheckpoint>> {
        tokio::select! {
            result = self.services.files.checkpoint(&self.settings.roots, turn) => result.ok().flatten(),
            _ = self.services.clock.sleep(Duration::from_secs(10)) => None,
        }
    }

    pub(super) async fn turn_file_skills(
        &self,
        start: &mut AgentStart,
        negotiated: &Negotiated,
    ) -> Option<Box<dyn TurnSkills>> {
        if start.choice.agent == Agent::Codex
            && !negotiated.capabilities.contains(&KnownCapability::Skills)
        {
            return None;
        }
        let skills = self
            .services
            .files
            .operations()
            .turn_skills(start.choice.agent)
            .await?;
        start.skill_directory = skills.discovery_directory().map(Path::to_owned);
        add_skills(&mut start.initial, &*skills);
        Some(skills)
    }

    pub(super) async fn put_attachment(
        &self,
        command: AttachmentPut,
        negotiated: &Negotiated,
    ) -> Result<(), Error> {
        let id = command.command_id.clone();
        let filter = &self.services.filter;
        if filter.identity(id.as_str()).is_err()
            || filter.identity(command.thread_id.as_str()).is_err()
        {
            return self.invalid(None).await;
        }
        if self.read_only(&command.thread_id).await? {
            return self.read_only_warning(Some(id)).await;
        }
        if negotiated
            .capabilities
            .contains(&KnownCapability::Attachments)
            && self
                .services
                .files
                .operations()
                .attachment_put(command)
                .await
                .is_ok()
        {
            return Ok(());
        }
        self.warn(
            "attachment_transfer_failed",
            "The attachment part could not be stored.",
            None,
            Some(id),
        )
        .await
    }

    pub(super) async fn save_missing_attachment_message(
        &self,
        turn: &TurnContext,
        message: MessageId,
    ) -> Result<(), Error> {
        let turn = turn.clone();
        self.journal
            .edit(move |state| {
                let record = state.open_turn_mut(&turn).ok_or(Error::InvalidState)?;
                if record.messages.contains(&message) {
                    return Ok(Change::Skip(()));
                }
                record.messages.push(message);
                Ok(Change::Save(()))
            })
            .await
    }
}

pub(super) fn add_skills(input: &mut AgentInput, skills: &dyn TurnSkills) {
    if let Some(message) = &input.message {
        let inputs = skills.codex_inputs(&message.text);
        input.codex_skills = (!inputs.is_empty()).then_some(inputs);
    }
}

pub(super) fn missing_attachments(
    ids: Option<&[AttachmentId]>,
    attachments: &ResolvedAttachments,
) -> bool {
    ids.is_some_and(|ids| !ids.is_empty()) && attachments.is_none()
}
