//! Correlate accepted Claude input with the provider's reply UUIDs.

use std::collections::VecDeque;

use runner_core::AgentEvent;
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use uuid::Uuid;

use crate::session::{InterruptReceipt, Output};

const MAX_OUTSTANDING: usize = 64;

#[derive(Default)]
pub(super) struct Inputs {
    sent: VecDeque<Sent>,
    current: Vec<MessageId>,
    associated: Vec<String>,
    unconsumed: Vec<CommandId>,
}

struct Sent {
    uuid: String,
    command_id: Option<CommandId>,
    answers: Vec<MessageId>,
    notes: Vec<NoticeId>,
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
            .filter_map(|sent| sent.command_id.as_ref())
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
        self.sent.retain(|sent| {
            sent.command_id
                .as_ref()
                .is_none_or(|id| !unconsumed.contains(id))
        });
        (retained, unconsumed)
    }

    pub(super) fn take_unconsumed(&mut self) -> Vec<CommandId> {
        std::mem::take(&mut self.unconsumed)
    }

    pub(super) fn can_send(&self) -> bool {
        self.sent.len() < MAX_OUTSTANDING
    }

    pub(super) fn sent(
        &mut self,
        uuid: Uuid,
        command_id: Option<CommandId>,
        answers: Vec<MessageId>,
        notes: Vec<NoticeId>,
    ) {
        self.unconsumed.extend(command_id.iter().cloned());
        self.sent.push_back(Sent {
            uuid: uuid.to_string(),
            command_id,
            answers,
            notes,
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
                let command_id = sent.command_id.take();
                if let Some(id) = &command_id {
                    self.unconsumed.retain(|input| input != id);
                }
                if command_id.is_some() || !sent.notes.is_empty() {
                    output.send(AgentEvent::InputConsumed {
                        command_id,
                        notices: std::mem::take(&mut sent.notes),
                    });
                }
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
