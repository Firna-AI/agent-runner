//! Ordered driver input, deferred messages, and durable note receipts.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{CommandId, MessageId, NoticeId};
use runner_protocol::turn_events::{NoticeRead, TurnContext};
use runner_protocol::turns::AgentChoice;

use crate::agent::{AgentInput, AgentSession, InputDisposition};
use crate::error::{AgentError, Error};
use crate::state::Change;

use super::Shared;
use super::end::{End, Failure};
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
    taken_notices: BTreeSet<NoticeId>,
    queue: VecDeque<(CommandId, AgentInput)>,
    awaiting_agent_replies: BTreeSet<MessageId>,
    pub(super) messages: Vec<MessageId>,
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
            taken_notices: BTreeSet::new(),
            queue: VecDeque::new(),
            awaiting_agent_replies: BTreeSet::new(),
            messages: Vec::new(),
        };
        initial
            .notices
            .retain(|note| state.seen_notices.insert(note.id.clone()));
        state
            .taken_notices
            .extend(initial.notices.iter().map(|note| note.id.clone()));
        state
            .messages
            .extend(initial.message.iter().map(|message| message.id.clone()));
        state
    }

    pub(super) fn is_empty(&self) -> bool {
        self.queue.is_empty() && !self.waiting_for_agent_replies()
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
                    self.queue.push_back((request.command_id, input));
                    return self.feed(shared, turn, session).await;
                }
            }
            Steering::Interrupt => {
                let queued = match session.interrupt().await {
                    Ok(queued) => queued,
                    Err(error) => return Ok(Some(End::Failed(Failure::Agent(error)))),
                };
                self.awaiting_agent_replies = queued
                    .into_iter()
                    .filter(|id| self.messages.contains(id))
                    .collect();
                if !self.waiting_for_agent_replies() && self.intake.close_if_idle()? {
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
        while let Some((_, input)) = self.queue.front() {
            match session.input(input).await {
                Err(error) => return Ok(Some(End::Failed(Failure::Agent(error)))),
                Ok(InputDisposition::Deferred) => break,
                Ok(InputDisposition::Accepted) => {}
            }
            let Some((command_id, input)) = self.queue.pop_front() else {
                return Err(Error::Task);
            };
            self.taken_notices
                .extend(input.notices.into_iter().map(|note| note.id));
            if input.message.is_some() {
                self.intake.delivered(&command_id)?;
            }
            if let Some(message) = input.message
                && !self.messages.contains(&message.id)
            {
                let message_id = message.id;
                self.messages.push(message_id.clone());
                let turn = turn.clone();
                shared
                    .journal
                    .edit(move |state| {
                        let record = state.open_turn_mut(&turn).ok_or(Error::InvalidState)?;
                        record.messages.push(message_id);
                        Ok(Change::Save(()))
                    })
                    .await?;
            }
        }
        Ok(None)
    }

    pub(super) async fn receipt(
        &mut self,
        shared: &Shared,
        turn: &TurnContext,
        notes: Vec<NoticeId>,
    ) -> Result<(), Error> {
        let mut declared = BTreeSet::new();
        let ids: Vec<_> = notes
            .into_iter()
            .filter(|id| self.taken_notices.contains(id) && declared.insert(id.clone()))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let turn = turn.clone();
        let now = shared.services.clock.now()?;
        shared
            .journal
            .edit(move |state| {
                let mut appended = false;
                for notice_id in ids {
                    let record = state
                        .threads
                        .get_mut(&turn.thread_id)
                        .ok_or(Error::InvalidState)?;
                    if !record.read_notices.insert(notice_id.clone()) {
                        continue;
                    }
                    state.try_append(
                        Event::Builtin(BuiltinEvent::NoticeRead(NoticeRead {
                            turn: turn.clone(),
                            notice_ids: vec![notice_id],
                        })),
                        now,
                    )?;
                    appended = true;
                }
                Ok(if appended {
                    Change::Save(())
                } else {
                    Change::Skip(())
                })
            })
            .await?;
        self.taken_notices.retain(|id| !declared.contains(id));
        Ok(())
    }
}

fn provider_result(result: Result<(), AgentError>) -> Option<End> {
    result.err().map(|error| End::Failed(Failure::Agent(error)))
}
