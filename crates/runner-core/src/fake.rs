//! A deterministic echo agent for local protocol runs with no child process.

use std::collections::VecDeque;

use async_trait::async_trait;
use runner_protocol::credentials::LoginKind;
use runner_protocol::handshake::AgentOffer;
use runner_protocol::ids::{MessageId, NoticeId};
use runner_protocol::turns::{Agent, AgentChoice};
use tokio::sync::Mutex;

use crate::agent::{
    AgentDriver, AgentEvent, AgentInput, AgentSession, AgentStart, Conversation, InputDisposition,
    ReplyOutput,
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
            login_kind: request.credential.login_kind,
        };
        session
            .events
            .lock()
            .await
            .push_back(AgentEvent::Conversation(conversation));
        session.input(&request.initial).await?;
        Ok(Box::new(session))
    }
}

#[derive(Default)]
struct FakeSession {
    events: Mutex<VecDeque<AgentEvent>>,
}

#[async_trait]
impl AgentSession for FakeSession {
    async fn input(&self, input: &AgentInput) -> Result<InputDisposition, AgentError> {
        let mut events = self.events.lock().await;
        events.retain(|event| !matches!(event, AgentEvent::Idle));
        if !input.notices.is_empty() {
            events.push_back(AgentEvent::NoticesRead(
                input
                    .notices
                    .iter()
                    .map(|notice| notice.id.clone())
                    .collect(),
            ));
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
        Ok(InputDisposition::Accepted)
    }

    async fn interrupt(&self) -> Result<Vec<MessageId>, AgentError> {
        self.events
            .lock()
            .await
            .retain(|event| matches!(event, AgentEvent::Conversation(_)));
        Ok(Vec::new())
    }

    async fn settings(&self, _choice: &AgentChoice) -> Result<(), AgentError> {
        Ok(())
    }

    async fn next(&self) -> Result<Option<AgentEvent>, AgentError> {
        Ok(self.events.lock().await.pop_front())
    }

    async fn close(&self) -> Vec<NoticeId> {
        let mut notes = Vec::new();
        for event in self.events.lock().await.drain(..) {
            if let AgentEvent::NoticesRead(ids) = event {
                notes.extend(ids);
            }
        }
        notes
    }
}
