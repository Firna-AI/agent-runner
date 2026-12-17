//! Validate a new turn and save its identity before handing it to a driver.

use std::sync::Arc;

use runner_protocol::ids::MessageId;
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{Agent, Notice, TurnCommand};

use crate::agent::{AgentInput, AgentStart, Conversation};
use crate::error::{DiskError, Error};
use crate::link::Negotiated;
use crate::secrets::RunnerMcp;
use crate::state::{Change, OpenTurn, ThreadRecord, TurnRecord};

use super::Shared;
use super::end::{End, Failure};
use super::file_input::missing_attachments;
use super::file_queue::ResolvedAttachments;
use super::revocation::{Bearer, bearer};

struct Saved {
    instructions: Option<String>,
    conversation: Option<Conversation>,
    notices: Vec<Notice>,
}

enum Admission {
    Skip,
    Stopped,
    Deny(Failure),
    Start(Saved),
}

impl Shared {
    pub(super) async fn prepare(
        &self,
        mut command: TurnCommand,
        negotiated: &Negotiated,
        resolved_attachments: ResolvedAttachments,
    ) -> Result<Option<AgentStart>, Error> {
        let turn = TurnContext {
            thread_id: command.thread_id.clone(),
            turn_id: command.turn_id.clone(),
        };
        if !self
            .admit_turn(
                &turn,
                &command.command_id,
                &command.message.id,
                command.choice.agent,
                &command.credential,
                &negotiated.offers,
            )
            .await?
        {
            return Ok(None);
        }
        let message = command.message.id.clone();
        let attachment_missing =
            missing_attachments(command.attachments.as_deref(), &resolved_attachments);
        let instructions = match command.instructions.take() {
            Some(text) => Some(self.services.filter.text(&text)?),
            None => None,
        };
        let saved = match self
            .reserve(
                turn.clone(),
                command.choice.agent,
                message.clone(),
                instructions,
                attachment_missing,
                command.notices.take().unwrap_or_default(),
            )
            .await
        {
            Ok(Admission::Start(saved)) => saved,
            Ok(Admission::Skip) => return Ok(None),
            Ok(Admission::Stopped) => {
                self.finish_pending_stop(turn, bearer(&command.credential))
                    .await?;
                return Ok(None);
            }
            Ok(Admission::Deny(failure)) => {
                self.reject(turn, Some(message), failure, bearer(&command.credential))
                    .await?;
                return Ok(None);
            }
            Err(Error::Disk(DiskError::Write)) => {
                self.reject(
                    turn,
                    Some(message),
                    Failure::Save,
                    bearer(&command.credential),
                )
                .await?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        self.remember_credential(&turn, &command.credential).await;

        let mut mcp_servers = command.mcp_servers.unwrap_or_default();
        if mcp_servers.remove(RunnerMcp::NAME).is_some() {
            self.warn(
                "reserved_mcp_server",
                "The runner server name is reserved.",
                Some(turn.clone()),
                None,
            )
            .await?;
        }
        Ok(Some(AgentStart {
            turn,
            choice: command.choice,
            instructions: saved.instructions,
            conversation: saved.conversation,
            initial: AgentInput {
                message: Some(command.message),
                attachments: resolved_attachments.unwrap_or_default(),
                notices: saved.notices,
                ..Default::default()
            },
            commit_author: command.commit_author,
            mcp_servers,
            tools: negotiated.tools.clone(),
            runner_mcp: self.tools.config(),
            credential: command.credential,
            settings: Arc::new(self.settings.agents.clone()),
            skill_directory: None,
        }))
    }

    pub(super) async fn finish_pending_stop(
        &self,
        turn: TurnContext,
        credential: Option<Bearer<'_>>,
    ) -> Result<(), Error> {
        self.revoke_refused_turn(&turn, credential).await;
        self.finish(turn, End::Stopped, None, None).await
    }

    async fn reserve(
        &self,
        turn: TurnContext,
        agent: Agent,
        message: MessageId,
        instructions: Option<String>,
        attachment_missing: bool,
        notices: Vec<Notice>,
    ) -> Result<Admission, Error> {
        let commands = self.commands.clone();
        self.journal
            .edit(move |state| {
                if state.knows_turn(&turn) {
                    return Ok(Change::Skip(Admission::Skip));
                }
                if commands.pending_stopped(&turn)? {
                    return Ok(Change::Skip(Admission::Stopped));
                }
                let thread = state
                    .threads
                    .entry(turn.thread_id.clone())
                    .or_insert_with(|| ThreadRecord::new(None, None));
                if thread.agent.is_some_and(|saved| saved != agent) {
                    return Ok(Change::Skip(Admission::Deny(Failure::AgentMismatch)));
                }
                if thread
                    .turns
                    .values()
                    .any(|turn| matches!(turn, TurnRecord::Open(_)))
                {
                    return Ok(Change::Skip(Admission::Deny(Failure::ThreadBusy)));
                }
                if attachment_missing {
                    return Ok(Change::Skip(Admission::Deny(Failure::AttachmentMissing)));
                }
                if thread.agent.is_none() {
                    thread.agent = Some(agent);
                    thread.instructions = instructions;
                }
                thread.turns.insert(
                    turn.turn_id,
                    TurnRecord::Open(OpenTurn {
                        messages: vec![message],
                        ..OpenTurn::default()
                    }),
                );
                Ok(Change::Save(Admission::Start(Saved {
                    conversation: thread.conversation.clone(),
                    instructions: thread.instructions.clone(),
                    notices: state.unread_notices(&turn.thread_id, notices),
                })))
            })
            .await
    }
}
