//! A deterministic echo agent for local protocol runs with no child process.

use std::collections::VecDeque;

use async_trait::async_trait;
use runner_protocol::credentials::LoginKind;
use runner_protocol::handshake::AgentOffer;
use runner_protocol::ids::{CommandId, MessageId, NoticeId};
use runner_protocol::turns::{Agent, AgentChoice};
use tokio::sync::Mutex;

use crate::agent::{
    AgentClose, AgentDriver, AgentEvent, AgentInput, AgentSession, AgentStart, Conversation,
    InputDisposition, ReplyOutput,
};
use crate::error::AgentError;

/// An in-process agent that echoes messages and acknowledges app notes.
pub struct FakeDriver;

#[async_trait]
impl AgentDriver for FakeDriver {
    fn offers(&self) -> Vec<AgentOffer> {
        [Agent::Claude, Agent::Codex]
            .into_iter()
            .map(|agent| AgentOffer {
                agent,
                version: "fake".to_owned(),
                login_kinds: vec![LoginKind::Token, LoginKind::ApiKey],
                machine_login: None,
            })
            .collect()
    }

    async fn start(&self, request: AgentStart) -> Result<Box<dyn AgentSession>, AgentError> {
        let session = FakeSession::default();
        let conversation = Conversation {
            reference: request.conversation.map_or_else(
                || format!("fake-{}", request.turn.thread_id.as_str()),
                |saved| saved.reference,
            ),
            login_kind: request.credential.login_kind(),
        };
        session
            .state
            .lock()
            .await
            .events
            .push_back(AgentEvent::Conversation(conversation));
        session.record_input(None, &request.initial).await;
        Ok(Box::new(session))
    }
}

#[derive(Default)]
struct FakeSession {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    events: VecDeque<AgentEvent>,
    held: Vec<(CommandId, Vec<NoticeId>)>,
}

impl FakeSession {
    async fn record_input(&self, command_id: Option<CommandId>, input: &AgentInput) {
        let mut state = self.state.lock().await;
        let State { events, held } = &mut *state;
        let notices: Vec<_> = input
            .notices
            .iter()
            .map(|notice| notice.id.clone())
            .collect();
        if input.message.is_none()
            && let Some(command) = command_id
        {
            held.push((command, notices));
            return;
        }
        events.retain(|event| !matches!(event, AgentEvent::Idle));
        for (command, notices) in held.drain(..) {
            events.push_back(AgentEvent::InputConsumed {
                command_id: Some(command),
                notices,
            });
        }
        if command_id.is_some() || !notices.is_empty() {
            events.push_back(AgentEvent::InputConsumed {
                command_id,
                notices,
            });
        }
        if let Some(message) = &input.message {
            events.push_back(AgentEvent::Output(ReplyOutput::Delta {
                id: message.id.clone(),
                text: message.text.clone(),
            }));
            events.push_back(AgentEvent::Output(ReplyOutput::Completed {
                id: message.id.clone(),
                text: message.text.clone(),
                answers: vec![message.id.clone()],
            }));
        }
        events.push_back(AgentEvent::Idle);
    }
}

#[async_trait]
impl AgentSession for FakeSession {
    async fn input(
        &self,
        command_id: &CommandId,
        input: &AgentInput,
    ) -> Result<InputDisposition, AgentError> {
        self.record_input(Some(command_id.clone()), input).await;
        Ok(InputDisposition::Accepted)
    }

    async fn interrupt(&self) -> Result<(Vec<MessageId>, Vec<CommandId>), AgentError> {
        let mut state = self.state.lock().await;
        state.events.retain(|event| {
            matches!(
                event,
                AgentEvent::Conversation(_) | AgentEvent::InputConsumed { .. }
            )
        });
        Ok((
            Vec::new(),
            state.held.drain(..).map(|(command, _)| command).collect(),
        ))
    }

    async fn settings(&self, _choice: &AgentChoice) -> Result<(), AgentError> {
        Ok(())
    }

    async fn next(&self) -> Result<Option<AgentEvent>, AgentError> {
        Ok(self.state.lock().await.events.pop_front())
    }

    async fn close(&self) -> AgentClose {
        let mut state = self.state.lock().await;
        AgentClose {
            events: state.events.drain(..).collect(),
            unconsumed: state.held.drain(..).map(|(command, _)| command).collect(),
        }
    }
}
