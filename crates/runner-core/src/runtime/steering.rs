//! Ordered driver input, deferred messages, and durable note receipts.

use std::collections::{BTreeSet, VecDeque};

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{MessageId, NoticeId};
use runner_protocol::turn_events::{NoticeRead, TurnContext};
use runner_protocol::turns::AgentChoice;
use tokio::sync::watch;

use crate::agent::{AgentInput, AgentSession, InputDisposition};
use crate::error::{AgentError, Error};
use crate::state::Change;

use super::Shared;
use super::end::{End, Failure};
use super::turn::until_stopped;

pub(super) enum Steering {
    Input(AgentInput),
    Interrupt,
    Settings(AgentChoice),
}

pub(super) struct Inputs {
    seen_notices: BTreeSet<NoticeId>,
    taken_notices: BTreeSet<NoticeId>,
    queue: VecDeque<AgentInput>,
    pub(super) messages: Vec<MessageId>,
}

impl Inputs {
    pub(super) fn new(read: BTreeSet<NoticeId>, initial: &mut AgentInput) -> Self {
        let mut state = Self {
            seen_notices: read,
            taken_notices: BTreeSet::new(),
            queue: VecDeque::new(),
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
        self.queue.is_empty()
    }

    pub(super) async fn steer(
        &mut self,
        shared: &Shared,
        turn: &TurnContext,
        session: &dyn AgentSession,
        stop: &watch::Receiver<bool>,
        work: Steering,
    ) -> Result<Option<End>, Error> {
        match work {
            Steering::Input(mut input) => {
                input
                    .notices
                    .retain(|note| self.seen_notices.insert(note.id.clone()));
                if input.message.is_some() || !input.notices.is_empty() {
                    self.queue.push_back(input);
                    return self.feed(shared, turn, session, stop).await;
                }
            }
            Steering::Interrupt => {
                if let Some(end) = provider_result(until_stopped(stop, session.interrupt()).await) {
                    return Ok(Some(end));
                }
                if !self.queue.iter().any(|input| input.message.is_some()) {
                    return Ok(Some(End::Stopped));
                }
                return self.feed(shared, turn, session, stop).await;
            }
            Steering::Settings(choice) => {
                return Ok(provider_result(
                    until_stopped(stop, session.settings(&choice)).await,
                ));
            }
        }
        Ok(None)
    }

    pub(super) async fn feed(
        &mut self,
        shared: &Shared,
        turn: &TurnContext,
        session: &dyn AgentSession,
        stop: &watch::Receiver<bool>,
    ) -> Result<Option<End>, Error> {
        while let Some(input) = self.queue.front() {
            match until_stopped(stop, session.input(input)).await {
                None => return Ok(Some(End::Stopped)),
                Some(Err(error)) => return Ok(Some(End::Failed(Failure::Agent(error)))),
                Some(Ok(InputDisposition::Deferred)) => break,
                Some(Ok(InputDisposition::Accepted)) => {}
            }
            let Some(input) = self.queue.pop_front() else {
                return Err(Error::Task);
            };
            self.taken_notices
                .extend(input.notices.into_iter().map(|note| note.id));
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
        let saved = ids.clone();
        shared
            .journal
            .edit(move |state| {
                for notice_id in saved {
                    state.try_append(
                        Event::Builtin(BuiltinEvent::NoticeRead(NoticeRead {
                            turn: turn.clone(),
                            notice_ids: vec![notice_id.clone()],
                        })),
                        now,
                    )?;
                    state
                        .threads
                        .get_mut(&turn.thread_id)
                        .ok_or(Error::InvalidState)?
                        .read_notices
                        .insert(notice_id);
                }
                Ok(Change::Save(()))
            })
            .await?;
        self.taken_notices.retain(|id| !declared.contains(id));
        Ok(())
    }
}

fn provider_result(result: Option<Result<(), AgentError>>) -> Option<End> {
    match result {
        None => Some(End::Stopped),
        Some(Err(error)) => Some(End::Failed(Failure::Agent(error))),
        Some(Ok(())) => None,
    }
}
