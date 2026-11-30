//! Read-only child turns and parent-before-child stream announcements.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use runner_protocol::envelope::EventEnvelope;
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{ThreadId, TurnId};
use runner_protocol::turn_events::{ThreadStarted, TurnContext, TurnStarted};
use runner_protocol::turns::{Agent, AgentChoice};
use runner_protocol::wire::Timestamp;
use uuid::Uuid;

use crate::agent::{ChildEvent, ChildId};
use crate::error::Error;
use crate::state::{Change, OpenTurn, State, ThreadRecord, TurnRecord};

use super::Shared;
use super::end::{End, Failure};
use super::output::emit_output;

#[derive(Default)]
pub(super) struct Children(BTreeMap<ChildId, TurnContext>);

impl Children {
    pub(super) async fn accept(
        &mut self,
        shared: &Arc<Shared>,
        root: &TurnContext,
        event: ChildEvent,
    ) -> Result<(), Error> {
        match event {
            ChildEvent::Started {
                id,
                parent,
                choice,
                description,
            } => {
                if self.0.contains_key(&id) {
                    return Ok(());
                }
                let parent = match parent {
                    Some(parent) => match self.0.get(&parent) {
                        Some(parent) => parent.clone(),
                        None => return Ok(()),
                    },
                    None => root.clone(),
                };
                let turn = TurnContext {
                    thread_id: ThreadId::new(Uuid::new_v4().to_string())?,
                    turn_id: TurnId::new(Uuid::new_v4().to_string())?,
                };
                if shared
                    .start_child(turn.clone(), parent, choice, description)
                    .await?
                {
                    self.0.insert(id, turn);
                }
            }
            ChildEvent::Output { id, output } => {
                if let Some(turn) = self.open(shared, &id).await {
                    emit_output(shared, turn, output, &[]).await?;
                }
            }
            ChildEvent::Exited { id, error } => {
                if let Some(turn) = self.open(shared, &id).await {
                    let end = error.map_or(End::Finished(None), |error| {
                        End::Failed(Failure::Agent(error))
                    });
                    shared.finish(turn.clone(), end, None, None).await?;
                }
            }
        }
        Ok(())
    }

    async fn open(&self, shared: &Shared, id: &ChildId) -> Option<&TurnContext> {
        let turn = self.0.get(id)?;
        shared
            .journal
            .inspect(|state| matches!(state.turn(turn), Some(TurnRecord::Open(_))))
            .await
            .then_some(turn)
    }
}

impl Shared {
    async fn start_child(
        &self,
        turn: TurnContext,
        parent: TurnContext,
        mut choice: AgentChoice,
        description: Option<String>,
    ) -> Result<bool, Error> {
        let time = self.services.clock.now()?;
        let filter = &self.services.filter;
        choice.model = filter.text(&choice.model)?;
        let description = match description {
            Some(description) => Some(filter.text(&description)?),
            None => None,
        };
        self.journal
            .edit(move |state| {
                if !matches!(state.turn(&parent), Some(TurnRecord::Open(_))) {
                    return Ok(Change::Skip(false));
                }
                state.announce_child_thread(&turn, &parent, choice.agent, description, time)?;
                state.announce_child_turn(&turn, choice.clone(), time, time)?;
                let mut thread = ThreadRecord::new(Some(choice.agent), None);
                thread.child_of = Some(parent);
                thread.turns.insert(
                    turn.turn_id,
                    TurnRecord::Open(OpenTurn {
                        messages: Vec::new(),
                        started_at: Some(time),
                        child_choice: Some(choice),
                    }),
                );
                state.threads.insert(turn.thread_id, thread);
                Ok(Change::Save(true))
            })
            .await
    }
}

impl State {
    fn turns_with_parent(&self, parent: Option<&TurnContext>, open_only: bool) -> Vec<TurnContext> {
        self.threads
            .iter()
            .filter(|(_, thread)| thread.child_of.as_ref() == parent)
            .flat_map(|(thread_id, thread)| {
                thread
                    .turns
                    .iter()
                    .filter(|(_, record)| !open_only || matches!(record, TurnRecord::Open(_)))
                    .map(|(turn_id, _)| TurnContext {
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                    })
            })
            .collect()
    }

    pub(super) fn open_turns(&self) -> Vec<TurnContext> {
        self.with_descendants(self.turns_with_parent(None, true), true)
    }

    pub(super) fn descendants(&self, parent: &TurnContext) -> Vec<TurnContext> {
        self.with_descendants(self.turns_with_parent(Some(parent), true), true)
    }

    fn with_descendants(&self, roots: Vec<TurnContext>, open_only: bool) -> Vec<TurnContext> {
        let mut waiting = VecDeque::from(roots);
        let mut visited = Vec::new();
        while let Some(turn) = waiting.pop_front() {
            waiting.extend(self.turns_with_parent(Some(&turn), open_only));
            visited.push(turn);
        }
        visited
    }

    pub(crate) fn announce_children(
        &mut self,
        time: Timestamp,
        pending: &VecDeque<EventEnvelope>,
    ) -> Result<(), Error> {
        let mut threads = BTreeSet::new();
        let mut starts = BTreeMap::new();
        for event in pending {
            match &event.event {
                Event::Builtin(BuiltinEvent::ThreadStarted(thread)) => {
                    threads.insert(&thread.thread_id);
                }
                Event::Builtin(BuiltinEvent::TurnStarted(start)) => {
                    starts.insert((&start.turn.thread_id, &start.turn.turn_id), &start.choice);
                }
                _ => {}
            }
        }
        for turn in self.with_descendants(self.turns_with_parent(None, false), false) {
            if threads.contains(&turn.thread_id) {
                continue;
            }
            let Some(parent) = self
                .threads
                .get(&turn.thread_id)
                .and_then(|thread| thread.child_of.clone())
            else {
                continue;
            };
            if let Some(choice) = starts.get(&(&turn.thread_id, &turn.turn_id)) {
                self.announce_child_thread(&turn, &parent, choice.agent, None, time)?;
                continue;
            }
            let (choice, started_at) = match self.turn(&turn) {
                Some(TurnRecord::Open(open)) => open
                    .child_choice
                    .clone()
                    .zip(open.started_at)
                    .ok_or(Error::InvalidState)?,
                Some(TurnRecord::Ended(end)) => match &end.child_start {
                    Some(start) => (start.choice.clone(), start.started_at),
                    None => continue,
                },
                None => continue,
            };
            self.announce_child_thread(&turn, &parent, choice.agent, None, time)?;
            self.announce_child_turn(&turn, choice, started_at, time)?;
        }
        Ok(())
    }

    fn announce_child_thread(
        &mut self,
        turn: &TurnContext,
        parent: &TurnContext,
        agent: Agent,
        description: Option<String>,
        time: Timestamp,
    ) -> Result<(), Error> {
        self.try_append(
            Event::Builtin(BuiltinEvent::ThreadStarted(ThreadStarted {
                thread_id: turn.thread_id.clone(),
                parent_thread_id: parent.thread_id.clone(),
                parent_turn_id: parent.turn_id.clone(),
                agent,
                description,
            })),
            time,
        )
    }

    fn announce_child_turn(
        &mut self,
        turn: &TurnContext,
        choice: AgentChoice,
        started: Timestamp,
        time: Timestamp,
    ) -> Result<(), Error> {
        self.try_append(
            Event::Builtin(BuiltinEvent::TurnStarted(TurnStarted {
                turn: turn.clone(),
                choice,
                message_ids: Vec::new(),
                started_at: started,
            })),
            time,
        )
    }
}
