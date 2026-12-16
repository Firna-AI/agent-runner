//! Correlate accepted Claude input with the provider's reply UUIDs.

use std::collections::VecDeque;

use runner_core::protocol::credentials::TurnLoginKind;
use runner_core::protocol::ids::{CommandId, MessageId};
use runner_core::{AgentError, AgentInput, InputDisposition};
use serde_json::json;
use uuid::Uuid;

use crate::process::{Pipe, SendError};
use crate::prompt::{HeldNotices, Prompt, Receipts};
use crate::session::{InterruptReceipt, Output};

use super::session::Claude;

const MAX_OUTSTANDING: usize = 64;

#[derive(Default)]
pub(super) struct Inputs {
    sent: VecDeque<Sent>,
    current: Vec<MessageId>,
    associated: Vec<String>,
    unconsumed: Vec<CommandId>,
    held: HeldNotices,
}

struct Sent {
    uuid: String,
    answers: Vec<MessageId>,
    receipts: Receipts,
}

impl Inputs {
    pub(super) fn pending(&self) -> bool {
        !self.sent.is_empty()
    }

    pub(super) fn matches(&self, ids: &[String]) -> bool {
        self.sent.iter().any(|sent| ids.contains(&sent.uuid))
    }

    pub(super) fn interrupt(&mut self, uuids: &[String]) -> InterruptReceipt {
        let retained = self.sent.iter().filter(|sent| uuids.contains(&sent.uuid));
        let commands: Vec<_> = retained
            .clone()
            .flat_map(|sent| sent.receipts.commands())
            .collect();
        let retained = retained
            .flat_map(|sent| sent.answers.iter().cloned())
            .collect();
        let mut unconsumed = Vec::new();
        self.unconsumed.retain(|id| {
            if commands.contains(&id) {
                return true;
            }
            unconsumed.push(id.clone());
            false
        });
        self.sent
            .retain(|sent| !sent.receipts.commands().any(|id| unconsumed.contains(id)));
        self.held.clear();
        (retained, unconsumed)
    }

    pub(super) fn take_unconsumed(&mut self) -> Vec<CommandId> {
        self.held.clear();
        std::mem::take(&mut self.unconsumed)
    }

    pub(super) fn can_send(&self) -> bool {
        self.sent.len() < MAX_OUTSTANDING
    }

    fn sent(&mut self, uuid: Uuid, answers: Vec<MessageId>, receipts: Receipts) {
        self.unconsumed.extend(receipts.primary_command().cloned());
        self.sent.push_back(Sent {
            uuid: uuid.to_string(),
            answers,
            receipts,
        });
    }

    pub(super) fn observe(&mut self, ids: &[String], output: &Output) -> &[MessageId] {
        let mut answers = Vec::new();
        let mut associated = Vec::new();
        for id in ids {
            if let Some(sent) = self.sent.iter_mut().find(|sent| sent.uuid == *id) {
                associated.push(id.clone());
                for answer in &sent.answers {
                    if !answers.contains(answer) {
                        answers.push(answer.clone());
                    }
                }
                sent.receipts.consume(&mut self.unconsumed, output);
            }
        }
        if !associated.is_empty() {
            self.current = answers;
            self.associated = associated;
        }
        &self.current
    }

    pub(super) fn complete(
        &mut self,
        ids: &[String],
        wake: bool,
        completed_normally: bool,
        output: &Output,
    ) -> Vec<MessageId> {
        let observed = !ids.is_empty() || !self.associated.is_empty();
        let inferred = if ids.is_empty() && !wake {
            if self.associated.is_empty() {
                self.sent
                    .front()
                    .map(|first| first.uuid.clone())
                    .into_iter()
                    .collect()
            } else {
                self.associated.clone()
            }
        } else {
            Vec::new()
        };
        let ids = if ids.is_empty() { &inferred } else { ids };
        let matched = self.matches(ids);
        if !matched && (wake || !ids.is_empty()) {
            return Vec::new();
        }
        if observed || completed_normally {
            self.observe(ids, output);
        } else if let Some(first) = self.sent.front() {
            self.current.clone_from(&first.answers);
        }
        self.sent.retain(|sent| !ids.contains(&sent.uuid));
        self.associated.clear();
        std::mem::take(&mut self.current)
    }

    pub(super) fn clear_association(&mut self) {
        self.current.clear();
        self.associated.clear();
    }
}

impl Claude {
    pub(super) async fn input(
        &mut self,
        pipe: &mut Pipe,
        command_id: Option<CommandId>,
        input: AgentInput,
        output: &Output,
    ) -> Result<InputDisposition, AgentError> {
        if input.message.is_none()
            && (self.background.reply_finished() || !self.inputs.held.is_empty())
            && let Some(command) = command_id
        {
            self.inputs
                .held
                .hold(command, input.notices, &mut self.inputs.unconsumed);
            return Ok(InputDisposition::Accepted);
        }
        if self.interrupted || self.at_limit || !self.inputs.can_send() {
            return Ok(InputDisposition::Deferred);
        }
        let prompt = Prompt::build(input, command_id, &self.inputs.held)?;
        let uuid = match self.submit(pipe, &prompt.text()).await {
            Ok(uuid) => uuid,
            Err(SendError::BrokenPipe) if self.login_kind == TurnLoginKind::Machine => {
                return Ok(InputDisposition::Deferred);
            }
            Err(_) => return Err(AgentError::Failed),
        };
        self.background.input(prompt.message.is_some());
        self.inputs.held.clear();
        self.inputs
            .sent(uuid, prompt.message.into_iter().collect(), prompt.receipts);
        self.reported = false;
        output.input_started();
        Ok(InputDisposition::Accepted)
    }

    pub(super) async fn continue_reply(
        &mut self,
        pipe: &mut Pipe,
        answers: Vec<MessageId>,
    ) -> Result<(), AgentError> {
        let prompt = "The connection to the model dropped before your last response finished. \
                       Continue from where you stopped. Do not repeat work that is already done. \
                       Start your reply with one short sentence that says the connection dropped \
                       and that you are continuing.";
        let uuid = self
            .submit(pipe, prompt)
            .await
            .or(Err(AgentError::Failed))?;
        self.inputs.sent(uuid, answers, Receipts::default());
        self.background.input(false);
        Ok(())
    }

    async fn submit(&self, pipe: &mut Pipe, text: &str) -> Result<Uuid, SendError> {
        let uuid = Uuid::new_v4();
        pipe.send(&json!({
            "type": "user",
            "uuid": uuid.to_string(),
            "session_id": self.reference.as_deref().unwrap_or_default(),
            "parent_tool_use_id": null,
            "message": { "role": "user", "content": text },
            "priority": "next",
        }))
        .await?;
        Ok(uuid)
    }
}
