//! Resolve attachments in protocol command order before handing input to the agent.

use std::path::Path;
use std::time::Duration;

use runner_protocol::files::AttachmentPut;
use runner_protocol::handshake::KnownCapability;
use runner_protocol::ids::{CommandId, MessageId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{Agent, MessageCommand};

use crate::agent::{AgentInput, AgentStart};
use crate::error::Error;
use crate::file_service::TurnSkills;
use crate::link::Negotiated;
use crate::services::FileCheckpoint;
use crate::state::Change;

use super::Shared;
use super::engine::Engine;
use super::file_queue::ResolvedAttachments;
use super::steering::Steering;

impl Engine {
    pub(super) async fn file_message(
        &self,
        command: MessageCommand,
        resolved_attachments: ResolvedAttachments,
        id: CommandId,
    ) -> Result<(), Error> {
        if self
            .shared
            .services
            .filter
            .identity(command.message.id.as_str())
            .is_err()
        {
            return self.shared.invalid(None).await;
        }
        let message = command.message.id.clone();
        let input = AgentInput {
            message: Some(command.message),
            attachments: command.attachments.unwrap_or_default(),
            resolved_attachments,
            ..Default::default()
        };
        let work = if missing_attachments(&input) {
            Steering::AttachmentMissing(message)
        } else {
            Steering::Input(input)
        };
        self.steer(
            TurnContext {
                thread_id: command.thread_id,
                turn_id: command.turn_id,
            },
            work,
            id,
        )
        .await
    }
}

impl Shared {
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

pub(super) fn missing_attachments(input: &AgentInput) -> bool {
    !input.attachments.is_empty() && input.resolved_attachments.is_none()
}
