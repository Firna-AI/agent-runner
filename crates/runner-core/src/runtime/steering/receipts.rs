//! Record input acceptance and consumption, and return abandoned input to the queue.

use std::collections::{BTreeSet, VecDeque};

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{CommandId, MessageId, NoticeId};
use runner_protocol::turn_events::{NoticeRead, TurnContext};
use runner_protocol::wire::PositiveCount;

use crate::error::Error;
use crate::state::Change;

use super::{Inputs, Shared};

impl Inputs {
    pub(in crate::runtime) async fn consumed(
        &mut self,
        shared: &Shared,
        turn: &TurnContext,
        command: Option<&CommandId>,
        notes: Vec<NoticeId>,
    ) -> Result<(), Error> {
        self.acknowledge(shared, turn, command, notes).await?;
        if let Some(command) = command
            && let Some(pending) = self.accepted.remove(command)
            && let Some(message) = pending.input.message
        {
            self.consumed_messages.insert(message.id);
        }
        Ok(())
    }

    pub(super) async fn acknowledge(
        &mut self,
        shared: &Shared,
        turn: &TurnContext,
        command: Option<&CommandId>,
        notes: Vec<NoticeId>,
    ) -> Result<(), Error> {
        let message = self.accept_offer(command)?;
        let mut declared = BTreeSet::new();
        let notes = notes
            .into_iter()
            .filter(|id| self.offered_notices.contains(id) && declared.insert(id.clone()))
            .collect::<Vec<_>>();
        if message.is_none() && notes.is_empty() {
            return Ok(());
        }
        save_receipt(shared, turn, message, notes).await?;
        self.offered_notices.retain(|id| !declared.contains(id));
        Ok(())
    }

    fn accept_offer(&mut self, command: Option<&CommandId>) -> Result<Option<MessageId>, Error> {
        if !self.offering || self.queue.front().map(|(id, _)| id) != command {
            return Ok(None);
        }
        let (command, pending) = self.queue.pop_front().ok_or(Error::Task)?;
        self.offering = false;
        let mut new_message = None;
        if let Some(message) = &pending.input.message {
            self.intake.delivered(&command)?;
            if !self.messages.contains(&message.id) {
                self.messages.push(message.id.clone());
                new_message = Some(message.id.clone());
            }
        }
        self.accepted.insert(command, pending);
        Ok(new_message)
    }

    pub(in crate::runtime) async fn restore(
        &mut self,
        shared: &Shared,
        turn: &TurnContext,
        commands: Vec<CommandId>,
    ) -> Result<(), Error> {
        let mut restored = VecDeque::new();
        let mut undelivered = Vec::new();
        let mut removed = BTreeSet::new();
        for command in commands {
            let Some(pending) = self.accepted.remove(&command) else {
                continue;
            };
            for note in &pending.input.notices {
                self.offered_notices.remove(&note.id);
            }
            if let Some(message) = &pending.input.message {
                undelivered.push((command.clone(), pending.permit.clone()));
                removed.insert(message.id.clone());
            }
            restored.push_back((command, pending));
        }
        if restored.is_empty() {
            return Ok(());
        }
        restored.append(&mut self.queue);
        self.queue = restored;
        self.intake.restore(undelivered)?;
        removed.retain(|id| {
            !self.consumed_messages.contains(id)
                && !self.accepted.values().any(|pending| {
                    pending
                        .input
                        .message
                        .as_ref()
                        .is_some_and(|message| &message.id == id)
                })
        });
        if removed.is_empty() {
            return Ok(());
        }
        self.messages.retain(|id| !removed.contains(id));
        let turn = turn.clone();
        shared
            .journal
            .edit(move |state| {
                let open = state.open_turn_mut(&turn).ok_or(Error::InvalidState)?;
                open.messages.retain(|id| !removed.contains(id));
                Ok(Change::Save(()))
            })
            .await
    }
}

async fn save_receipt(
    shared: &Shared,
    turn: &TurnContext,
    message: Option<MessageId>,
    notes: Vec<NoticeId>,
) -> Result<(), Error> {
    let turn = turn.clone();
    let now = shared.services.clock.now()?;
    shared
        .journal
        .edit(move |state| {
            let mut changed = message.is_some();
            if let Some(message) = message {
                let open = state.open_turn_mut(&turn).ok_or(Error::InvalidState)?;
                open.messages.push(message);
            }
            for notice_id in notes {
                if !state.has_read_notice(&turn.thread_id, &notice_id) {
                    state.try_append(
                        Event::Builtin(BuiltinEvent::NoticeRead(NoticeRead {
                            turn: turn.clone(),
                            notice_ids: vec![notice_id.clone()],
                        })),
                        now,
                    )?;
                    let record = state
                        .threads
                        .get_mut(&turn.thread_id)
                        .ok_or(Error::InvalidState)?;
                    record
                        .read_notices
                        .insert(notice_id, PositiveCount::new(state.last_event.get())?);
                    changed = true;
                }
            }
            Ok(if changed {
                Change::Save(())
            } else {
                Change::Skip(())
            })
        })
        .await
}
