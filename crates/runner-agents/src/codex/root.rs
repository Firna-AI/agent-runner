//! The App Server turn tied to the runner's root conversation.

use std::collections::BTreeSet;

use runner_core::protocol::ids::{CommandId, MessageId};
use runner_core::protocol::turns::{AgentChoice, Notice};
use runner_core::{AgentEvent, ReplyOutput};

use crate::prompt::{HeldNotices, Receipts};
use crate::session::Output;

use super::wire::responses::Turn;

#[derive(Default)]
pub(super) struct Root {
    pub(super) thread: String,
    pub(super) choice: Option<AgentChoice>,
    pub(super) interrupting: bool,
    pub(super) held: HeldNotices,
    turn: Phase,
    inputs: Vec<Input>,
    unconsumed: Vec<CommandId>,
    completed: BTreeSet<String>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Starting,
    Active(String),
}

pub(super) struct Input {
    pub(super) id: String,
    pub(super) message: Option<MessageId>,
    pub(super) receipts: Receipts,
    pub(super) consumed: bool,
}

impl Root {
    pub(super) fn active(&self) -> Option<&str> {
        match &self.turn {
            Phase::Active(id) => Some(id),
            _ => None,
        }
    }

    pub(super) fn matches(&self, thread: &str, turn: &str) -> bool {
        self.thread == thread
            && (matches!(self.turn, Phase::Starting) || self.active() == Some(turn))
    }

    pub(super) fn begin(&mut self, choice: AgentChoice) {
        self.turn = Phase::Starting;
        self.choice = Some(choice);
        self.interrupting = false;
        self.inputs.clear();
        self.completed.clear();
    }

    pub(super) fn started(&mut self, turn: Turn) {
        if matches!(self.turn, Phase::Starting) {
            self.turn = Phase::Active(turn.id);
        }
    }

    pub(super) fn idle(&mut self, output: &Output) {
        self.turn = Phase::Idle;
        self.interrupting = false;
        output.send(AgentEvent::Idle);
    }

    pub(super) fn offered(&mut self, input: Input) {
        self.inputs.push(input);
    }

    pub(super) fn hold_notices(&mut self, command: CommandId, notices: Vec<Notice>) {
        self.held.hold(command, notices, &mut self.unconsumed);
    }

    pub(super) fn accepted(&mut self, id: &str) {
        if let Some(input) = self
            .inputs
            .iter()
            .find(|input| input.id == id && !input.consumed)
            && let Some(command) = input.receipts.primary_command()
        {
            self.unconsumed.push(command.clone());
        }
    }

    pub(super) fn take_unconsumed(&mut self) -> Vec<CommandId> {
        self.held.clear();
        let unconsumed = std::mem::take(&mut self.unconsumed);
        self.inputs
            .retain(|input| !input.receipts.commands().any(|id| unconsumed.contains(id)));
        unconsumed
    }

    pub(super) fn rejected(&mut self, id: &str) -> Option<Input> {
        let position = self
            .inputs
            .iter()
            .position(|input| input.id == id && !input.consumed)?;
        Some(self.inputs.remove(position))
    }

    pub(super) fn receipt(&mut self, id: &str, output: &Output) {
        if let Some(input) = self
            .inputs
            .iter_mut()
            .find(|input| input.id == id && !input.consumed)
        {
            input.consumed = true;
            input.receipts.consume(&mut self.unconsumed, output);
            self.held.remove_consumed(&self.unconsumed);
        }
    }

    pub(super) fn answer(&mut self, id: String, text: String, output: &Output) {
        let Ok(message_id) = MessageId::new(id.clone()) else {
            return;
        };
        if !self.completed.insert(id) {
            return;
        }
        let answers = if self.inputs.iter().any(|input| input.consumed) {
            self.inputs
                .iter()
                .filter(|input| input.consumed)
                .filter_map(|input| input.message.clone())
                .collect()
        } else {
            self.inputs
                .first()
                .and_then(|input| input.message.clone())
                .into_iter()
                .collect()
        };
        output.reply(None).send(ReplyOutput::Completed {
            id: message_id,
            text,
            answers,
        });
    }
}
