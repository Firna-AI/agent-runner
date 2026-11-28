//! Resolve attachments in protocol command order before handing input to the agent.

use std::path::Path;
use std::time::Duration;

use runner_protocol::files::AttachmentPut;
use runner_protocol::handshake::KnownCapability;
use runner_protocol::ids::{CommandId, MessageId, ThreadId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{Agent, MessageCommand};

use crate::agent::{AgentInput, AgentStart};
use crate::error::{Error, ServiceError};
use crate::file_service::TurnSkills;
use crate::link::Negotiated;
use crate::services::FileCheckpoint;
use crate::state::Change;

use super::Shared;
use super::engine::Engine;
use super::steering::Steering;

impl Engine {
    pub(super) async fn file_message(
        &self,
        command: MessageCommand,
        negotiated: &Negotiated,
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
        let mut input = AgentInput {
            attachments: command.attachments.unwrap_or_default(),
            ..Default::default()
        };
        let work = match self
            .shared
            .resolve_attachments(&mut input, &command.thread_id, negotiated)
            .await
        {
            Ok(()) => {
                input.message = Some(command.message);
                Steering::Input(input)
            }
            Err(_) => Steering::AttachmentMissing(command.message.id),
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

    pub(super) async fn resolve_attachments(
        &self,
        input: &mut AgentInput,
        thread: &ThreadId,
        negotiated: &Negotiated,
    ) -> Result<(), ServiceError> {
        if input.attachments.is_empty() {
            return Ok(());
        }
        if !negotiated
            .capabilities
            .contains(&KnownCapability::Attachments)
        {
            return Err(ServiceError);
        }
        input.resolved_attachments = Some(
            self.services
                .files
                .operations()
                .attachments(thread, &input.attachments)
                .await?,
        );
        Ok(())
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
