//! Publish approved-run requests and backend tool calls through the durable outbox.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use runner_protocol::backend_tools::{BackendTool, ToolCall};
use runner_protocol::commands::BuiltinCommand;
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{BackendToolName, CallId, RequestId};
use runner_protocol::secrets::SecretRequest;
use runner_protocol::sensitive::JsonObject;
use runner_protocol::wire::Timestamp;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::Error;
use crate::runtime::Shared;
use crate::state::Change;

use super::process::ApprovedRun;
use super::registry::{Decision, Session};
use super::wire::{
    BackendReply, Operation, SecretInput, SecretReply, SocketReply, SocketRequest, ToolError,
    WithoutRun,
};

const APPROVAL_MS: i64 = 90_000;

impl Shared {
    pub(crate) fn answer_tool(&self, command: &BuiltinCommand) -> Result<bool, Error> {
        let clock = &*self.services.clock;
        match command {
            BuiltinCommand::SecretGrant(grant) => {
                self.tools.approvals.answer(&grant.request_id, clock, || {
                    Decision::Grant(grant.values.clone())
                })?
            }
            BuiltinCommand::SecretDeny(deny) => {
                self.tools.approvals.answer(&deny.request_id, clock, || {
                    Decision::Deny(deny.message.clone())
                })?
            }
            BuiltinCommand::ToolResult(result) => {
                self.tools
                    .calls
                    .answer(&result.call_id, clock, || result.clone())?
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(super) async fn local_tool(&self, request: SocketRequest) -> SocketReply {
        self.handle_tool(request)
            .await
            .unwrap_or_else(SocketReply::Error)
    }

    async fn handle_tool(&self, request: SocketRequest) -> Result<SocketReply, ToolError> {
        let session = self.tools.authenticate(&request.key)?;
        let _work = session.work.read().await;
        if session.is_ended() {
            return Err(ToolError::Unauthorized);
        }
        match request.operation {
            Operation::List => self.tool_list(&session).map(SocketReply::Tools),
            Operation::GitCredential => Ok(SocketReply::GitCredential(
                session.request_git_credential(&self.services).await,
            )),
            Operation::Secret { input } => {
                self.secret(&session, input).await.map(SocketReply::Secret)
            }
            Operation::Backend { name, input } => self
                .backend_tool(&session, name, input)
                .await
                .map(SocketReply::Backend),
        }
    }

    fn tool_list(&self, session: &Session) -> Result<Vec<BackendTool>, ToolError> {
        let filter = &self.services.filter;
        let mut tools = Vec::new();
        for tool in session.tools.iter() {
            match filter.identity(tool.name.as_str()) {
                Err(Error::Identity) => continue,
                Err(_) => return Err(ToolError::Unavailable),
                Ok(()) => {}
            }
            let mut input_schema = filter
                .object(tool.input_schema.clone())
                .or(Err(ToolError::Unavailable))?;
            if input_schema != tool.input_schema {
                input_schema = JsonObject::new(Map::from_iter([(
                    "type".to_owned(),
                    Value::String("object".to_owned()),
                )]));
            }
            tools.push(BackendTool {
                name: tool.name.clone(),
                description: filter
                    .text(&tool.description)
                    .or(Err(ToolError::Unavailable))?,
                input_schema,
            });
        }
        Ok(tools)
    }

    async fn secret(
        &self,
        session: &Arc<Session>,
        input: SecretInput,
    ) -> Result<SecretReply, ToolError> {
        input.validate()?;
        let expired = || SecretReply::NoRun(WithoutRun::Expired);
        if !session.running().await {
            return Ok(expired());
        }
        let environment = session.environment.get().ok_or(ToolError::Environment)?;
        let clock = &*self.services.clock;
        let now = clock.now().or(Err(ToolError::Unavailable))?;
        let expires_at = Timestamp::from_millis(now.as_millis() + APPROVAL_MS)
            .or(Err(ToolError::Unavailable))?;
        let request_id =
            RequestId::new(Uuid::new_v4().to_string()).or(Err(ToolError::Unavailable))?;
        let request = SecretRequest {
            request_id: request_id.clone(),
            thread_id: session.turn.thread_id.clone(),
            turn_id: session.turn.turn_id.clone(),
            names: input.secrets.clone(),
            command: input.command.clone(),
            reason: input.reason,
            expires_at,
        };
        let decision = {
            let mut approval = self
                .tools
                .approvals
                .begin(request_id, session.clone(), Some(expires_at))
                .or(Err(ToolError::Unavailable))?;
            if !self
                .publish(session, BuiltinEvent::SecretRequest(request), now)
                .await?
            {
                return Ok(expired());
            }
            let current = clock.now().or(Err(ToolError::Unavailable))?;
            let remaining = (expires_at.as_millis() - current.as_millis()).clamp(0, APPROVAL_MS);
            tokio::select! {
                biased;
                _ = session.ended() => None,
                reply = &mut approval.receive => reply.ok(),
                _ = async {
                    if remaining > 0 {
                        clock.sleep(Duration::from_millis(remaining as u64)).await;
                    }
                } => None,
            }
        };
        let filter = &self.services.filter;
        let mut granted = match decision {
            Some(Decision::Grant(values)) => values,
            Some(Decision::Deny(message)) => {
                let message = message
                    .as_deref()
                    .map(|text| filter.text(text))
                    .transpose()
                    .or(Err(ToolError::Unavailable))?;
                return Ok(SecretReply::NoRun(WithoutRun::Denied { message }));
            }
            None => return Ok(expired()),
        };
        let values = input
            .secrets
            .into_iter()
            .map(|name| {
                let value = granted.remove(&name)?;
                (!value.expose().contains('\0')).then_some((name, value))
            })
            .collect::<Option<BTreeMap<_, _>>>();
        let Some(values) = values else {
            self.warn(
                "invalid_grant",
                "The grant did not supply a usable value for each requested name.",
                Some(session.turn.clone()),
                None,
            )
            .await
            .or(Err(ToolError::Unavailable))?;
            return Ok(SecretReply::NoRun(WithoutRun::Denied { message: None }));
        };
        if session.is_ended() {
            return Ok(expired());
        }
        for value in values.values() {
            filter
                .register_secret(value)
                .or(Err(ToolError::Unavailable))?;
        }
        let directory = self
            .settings
            .roots
            .first()
            .ok_or(ToolError::Unavailable)?
            .path
            .clone();
        let run = ApprovedRun {
            command: input.command,
            directory,
            environment,
            values,
        };
        match self.tools.process.run(run, filter, session).await {
            Err(ToolError::TurnEnded) => Ok(expired()),
            result => result.map(SecretReply::Ran),
        }
    }

    async fn backend_tool(
        &self,
        session: &Arc<Session>,
        name: BackendToolName,
        input: JsonObject,
    ) -> Result<BackendReply, ToolError> {
        if !session.tools.iter().any(|tool| tool.name == name) {
            return Err(ToolError::UnknownTool);
        }
        if !session.running().await {
            return Err(ToolError::TurnEnded);
        }
        let now = self.services.clock.now().or(Err(ToolError::Unavailable))?;
        let call_id = CallId::new(Uuid::new_v4().to_string()).or(Err(ToolError::Unavailable))?;
        let mut pending = self
            .tools
            .calls
            .begin(call_id.clone(), session.clone(), None)
            .or(Err(ToolError::Unavailable))?;
        let call = ToolCall {
            call_id,
            thread_id: session.turn.thread_id.clone(),
            turn_id: session.turn.turn_id.clone(),
            name,
            input,
        };
        if !self
            .publish(session, BuiltinEvent::ToolCall(call), now)
            .await?
        {
            return Err(ToolError::TurnEnded);
        }
        let reply = tokio::select! {
            biased;
            _ = session.ended() => return Err(ToolError::TurnEnded),
            reply = &mut pending.receive => reply.or(Err(ToolError::TurnEnded))?,
        };
        let text = self
            .services
            .filter
            .text(&reply.text)
            .or(Err(ToolError::Unavailable))?;
        Ok(BackendReply {
            text,
            is_error: reply.is_error.unwrap_or_default(),
        })
    }

    async fn publish(
        &self,
        session: &Arc<Session>,
        event: BuiltinEvent,
        now: Timestamp,
    ) -> Result<bool, ToolError> {
        let secret = matches!(event, BuiltinEvent::SecretRequest(_));
        let session = session.clone();
        let filter = self.services.filter.clone();
        let result = self
            .journal
            .edit(move |state| {
                if session.is_ended() {
                    return Ok(Change::Skip(Ok(false)));
                }
                for event in filter.event(Event::Builtin(event))? {
                    if !state.append_or_warn(event, now)? {
                        return Ok(Change::Save(Err(ToolError::TooLarge)));
                    }
                }
                Ok(Change::Save(Ok(true)))
            })
            .await;
        match result {
            Err(Error::Identity) if secret => Err(ToolError::InvalidCommand),
            Err(Error::Identity) => Err(ToolError::UnknownTool),
            Ok(published) => published,
            Err(_) => Err(ToolError::Unavailable),
        }
    }
}
