//! Validate a new turn and save its identity before handing it to a driver.

use std::sync::Arc;

use runner_protocol::credentials::parse_gateway_url;
use runner_protocol::ids::{CommandId, MessageId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{Agent, McpServer, Notice, TurnCommand};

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

const MIN_MCP_SECRET_SCALARS: usize = 8;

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
        let Some(message) = self
            .screen_turn(
                &turn,
                Some(command.command_id.clone()),
                Some(command.message.id.clone()),
                Some(bearer(&command.credential)),
            )
            .await?
        else {
            return Ok(None);
        };
        let credential = &command.credential;
        let valid_gateway = parse_gateway_url(&credential.gateway_url).is_some()
            && self
                .services
                .turn_revoker
                .as_ref()
                .is_none_or(|revoker| revoker.revocation_url(&credential.gateway_url).is_ok());
        if !valid_gateway
            || credential
                .git_credential_url
                .as_deref()
                .is_some_and(|url| parse_gateway_url(url).is_none())
        {
            self.reject(
                turn,
                Some(message),
                Failure::InvalidCommand,
                valid_gateway.then(|| bearer(credential)),
            )
            .await?;
            return Ok(None);
        }
        let offered = self.offers.iter().any(|offer| {
            offer.agent == command.choice.agent
                && offer.login_kinds.contains(&command.credential.login_kind)
        });
        if !offered {
            self.reject(
                turn,
                Some(message),
                Failure::Agent(AgentError::Unavailable),
                Some(bearer(&command.credential)),
            )
            .await?;
            return Ok(None);
        }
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

    pub(super) async fn screen_turn(
        &self,
        turn: &TurnContext,
        command: Option<CommandId>,
        message: Option<MessageId>,
        credential: Option<Bearer<'_>>,
    ) -> Result<Option<MessageId>, Error> {
        match self.check_turn(turn) {
            Ok(()) => {}
            Err(Error::Identity) => {
                self.invalid(None).await?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        if self.read_only(&turn.thread_id).await? {
            self.read_only_warning(command).await?;
            return Ok(None);
        }
        if let Some(message) = message {
            match self.services.filter.identity(message.as_str()) {
                Ok(()) if self.check_end_identity(turn).await? => return Ok(Some(message)),
                Ok(()) => return Ok(None),
                Err(Error::Identity) => {}
                Err(error) => return Err(error),
            }
        }
        self.reject(turn.clone(), None, Failure::InvalidCommand, credential)
            .await?;
        Ok(None)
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

    pub(super) fn register_turn_secrets(&self, command: &TurnCommand) -> Result<(), Error> {
        let filter = &self.services.filter;
        filter.register_token(&command.credential.token)?;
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
