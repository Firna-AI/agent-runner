//! Ordered driver input, deferred messages, and durable note receipts.

mod receipts;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use runner_protocol::ids::{CommandId, MessageId, NoticeId, ThreadId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::AgentChoice;

use crate::agent::{AgentInput, AgentSession, InputDisposition};
use crate::error::{AgentError, Error};
use crate::link::CommandPermit;

use super::Shared;
use super::end::{End, Failure};
use super::engine::Engine;
use super::intake::Intake;

pub(super) enum Steering {
    Input(AgentInput),
    AttachmentMissing(MessageId),
    Interrupt,
    Settings(AgentChoice),
}

pub(super) struct Steered {
    pub(super) command_id: CommandId,
    pub(super) work: Steering,
    pub(super) permit: CommandPermit,
}

impl Steered {
    pub(super) fn is_message(&self) -> bool {
        matches!(&self.work, Steering::Input(input) if input.message.is_some())
            || matches!(&self.work, Steering::AttachmentMissing(_))
    }

    pub(super) fn warning_id(&self) -> Option<&CommandId> {
        (self.is_message() || matches!(self.work, Steering::Interrupt)).then_some(&self.command_id)
    }
}

pub(super) struct Inputs {
    intake: Arc<Intake>,
    seen_notices: BTreeSet<NoticeId>,
    offered_notices: BTreeSet<NoticeId>,
    queue: VecDeque<(CommandId, PendingInput)>,
    offering: bool,
    accepted: BTreeMap<CommandId, PendingInput>,
    consumed_messages: BTreeSet<MessageId>,
    awaiting_agent_replies: BTreeSet<MessageId>,
    pub(super) messages: Vec<MessageId>,
}

struct PendingInput {
    input: AgentInput,
    permit: CommandPermit,
}

impl Inputs {
    pub(super) fn new(
        read: BTreeSet<NoticeId>,
        initial: &mut AgentInput,
        intake: Arc<Intake>,
    ) -> Self {
        let mut state = Self {
            intake,
            seen_notices: read,
            offered_notices: BTreeSet::new(),
            queue: VecDeque::new(),
            offering: false,
            accepted: BTreeMap::new(),
            consumed_messages: BTreeSet::new(),
            awaiting_agent_replies: BTreeSet::new(),
            messages: Vec::new(),
        };
        initial
            .notices
            .retain(|note| state.seen_notices.insert(note.id.clone()));
        state
            .offered_notices
            .extend(initial.notices.iter().map(|note| note.id.clone()));
        state
            .messages
            .extend(initial.message.iter().map(|message| message.id.clone()));
        state
            .consumed_messages
            .extend(state.messages.iter().cloned());
        state
    }

    pub(super) fn close_if_no_message_waits(&self) -> Result<bool, Error> {
        if self.waiting_for_agent_replies() {
            return Ok(false);
        }
        self.intake.close_if_idle()
    }

    pub(super) fn waiting_for_agent_replies(&self) -> bool {
        !self.awaiting_agent_replies.is_empty()
    }

    pub(super) fn answered(&mut self, answers: &[MessageId]) {
        for id in answers {
            self.awaiting_agent_replies.remove(id);
        }
    }

    pub(super) async fn steer(
        &mut self,
        shared: &Shared,
        turn: &TurnContext,
        session: &dyn AgentSession,
        request: Steered,
    ) -> Result<Option<End>, Error> {
        match request.work {
            Steering::Input(mut input) => {
                input
                    .notices
                    .retain(|note| self.seen_notices.insert(note.id.clone()));
                if input.message.is_some() || !input.notices.is_empty() {
                    self.queue.push_back((
                        request.command_id,
                        PendingInput {
                            input,
                            permit: request.permit,
                        },
                    ));
                    return self.feed(shared, turn, session).await;
                }
            }
            Steering::Interrupt => {
                let (retained, unconsumed) = match session.interrupt().await {
                    Ok(receipt) => receipt,
                    Err(error) => return Ok(Some(End::Failed(Failure::Agent(error)))),
                };
                self.restore(shared, turn, unconsumed).await?;
                self.awaiting_agent_replies = retained
                    .into_iter()
                    .filter(|id| self.messages.contains(id))
                    .collect();
                if self.close_if_no_message_waits()? {
                    return Ok(Some(End::Stopped));
                }
                return self.feed(shared, turn, session).await;
            }
            Steering::Settings(choice) => {
                return Ok(provider_result(session.settings(&choice).await));
            }
            Steering::AttachmentMissing(message) => {
                self.intake.delivered(&request.command_id)?;
                shared
                    .save_missing_attachment_message(turn, message)
                    .await?;
                return Ok(Some(End::Failed(Failure::AttachmentMissing)));
            }
        }
        Ok(None)
    }

    pub(super) async fn feed(
        &mut self,
        shared: &Shared,
        turn: &TurnContext,
        session: &dyn AgentSession,
    ) -> Result<Option<End>, Error> {
        while let Some((command, pending)) = self.queue.front() {
            let input = &pending.input;
            self.offering = true;
            self.offered_notices
                .extend(input.notices.iter().map(|note| note.id.clone()));
            match session.input(command, input).await {
                Err(error) => return Ok(Some(End::Failed(Failure::Agent(error)))),
                Ok(InputDisposition::Deferred) => {
                    self.offering = false;
                    for note in &input.notices {
                        self.offered_notices.remove(&note.id);
                    }
                    break;
                }
                Ok(InputDisposition::Accepted) => {
                    let command = command.clone();
                    self.acknowledge(shared, turn, Some(&command), Vec::new())
                        .await?;
                }
            }
        }
        Ok(None)
    }
}

impl Engine {
    pub(super) async fn settings(
        &self,
        thread: ThreadId,
        choice: AgentChoice,
        id: CommandId,
        permit: CommandPermit,
    ) -> Result<(), Error> {
        if self.shared.read_only(&thread).await? {
            return self.shared.read_only_warning(Some(id)).await;
        }
        let Some(active) = self.active.get(&thread) else {
            return Ok(());
        };
        let agent = self
            .shared
            .journal
            .inspect(|state| state.threads.get(&thread).and_then(|record| record.agent))
            .await;
        if agent.is_some_and(|agent| agent != choice.agent) {
            return self
                .shared
                .warn(
                    "agent_mismatch",
                    "The thread belongs to a different agent.",
                    None,
                    None,
                )
                .await;
        }
        let turn = TurnContext {
            thread_id: thread,
            turn_id: active.id.clone(),
        };
        self.steer(turn, Steering::Settings(choice), id, permit)
            .await
    }
}

fn provider_result(result: Result<(), AgentError>) -> Option<End> {
    result.err().map(|error| End::Failed(Failure::Agent(error)))
}
