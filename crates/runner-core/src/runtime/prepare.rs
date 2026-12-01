//! Validate a new turn and save its identity before handing it to a driver.

use std::sync::Arc;

use runner_protocol::credentials::{TurnCredential, parse_gateway_url};
use runner_protocol::ids::{CommandId, MessageId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{Agent, Notice, TurnCommand};

use crate::agent::{AgentInput, AgentStart, Conversation};
use crate::error::{AgentError, DiskError, Error};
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
                self.reject(
                    turn,
                    Some(message),
                    failure,
                    Some(bearer(&command.credential)),
                )
                .await?;
                return Ok(None);
            }
            Err(Error::Disk(DiskError::Write)) => {
                self.reject(
                    turn,
                    Some(message),
                    Failure::Save,
                    Some(bearer(&command.credential)),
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
        credential: Bearer<'_>,
    ) -> Result<(), Error> {
        self.revoke_refused_turn(&turn, Some(credential)).await;
        self.finish(turn, End::Stopped, None, None).await
    }

    pub(super) async fn admit_turn(
        &self,
        turn: &TurnContext,
        command: &CommandId,
        message: &MessageId,
        agent: Agent,
        credential: &TurnCredential,
    ) -> Result<bool, Error> {
        let bearer = bearer(credential);
        if !self
            .screen_turn(turn, Some(command), Some(message), Some(bearer))
            .await?
        {
            return Ok(false);
        }
        let valid_gateway = self.valid_gateway(bearer.0);
        let failure =
            if !valid_gateway
                || credential
                    .git_credential_url
                    .as_deref()
                    .is_some_and(|url| parse_gateway_url(url).is_none())
            {
                Failure::InvalidCommand
            } else if !self.offers.iter().any(|offer| {
                offer.agent == agent && offer.login_kinds.contains(&credential.login_kind)
            }) {
                Failure::Agent(AgentError::Unavailable)
            } else {
                return Ok(true);
            };
        self.reject(
            turn.clone(),
            Some(message.clone()),
            failure,
            valid_gateway.then_some(bearer),
        )
        .await?;
        Ok(false)
    }

    fn valid_gateway(&self, gateway: &str) -> bool {
        parse_gateway_url(gateway).is_some()
            && self
                .services
                .turn_revoker
                .as_ref()
                .is_none_or(|revoker| revoker.revocation_url(gateway).is_ok())
    }

    pub(super) async fn screen_turn(
        &self,
        turn: &TurnContext,
        command: Option<&CommandId>,
        message: Option<&MessageId>,
        credential: Option<Bearer<'_>>,
    ) -> Result<bool, Error> {
        match self.check_turn(turn) {
            Ok(()) => {}
            Err(Error::Identity) => {
                self.invalid(None).await?;
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        if self.read_only(&turn.thread_id).await? {
            self.read_only_warning(command.cloned()).await?;
            return Ok(false);
        }
        if let Some(message) = message {
            match self.services.filter.identity(message.as_str()) {
                Ok(()) => return self.check_end_identity(turn).await,
                Err(Error::Identity) => {}
                Err(error) => return Err(error),
            }
        }
        let credential = credential.filter(|(gateway, _)| self.valid_gateway(gateway));
        self.reject(turn.clone(), None, Failure::InvalidCommand, credential)
            .await?;
        Ok(false)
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
