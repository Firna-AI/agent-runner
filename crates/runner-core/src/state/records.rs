//! State file schema and restart-safe command identities.

use std::collections::{BTreeMap, VecDeque};

use runner_protocol::envelope::EventEnvelope;
use runner_protocol::ids::{MessageId, NoticeId, RootId, StreamId, ThreadId, TurnId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{Agent, AgentChoice};
use runner_protocol::wire::{Count, PositiveCount, Timestamp};
use serde::{Deserialize, Serialize};

use crate::agent::Conversation;
use crate::error::Error;

use super::guards::GuardIndex;
use super::legacy;

const FORMAT: u32 = 2;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct State<T = ThreadRecord> {
    pub(super) format: u32,
    pub(crate) stream_id: StreamId,
    pub(crate) last_event: Count,
    pub(crate) confirmed: Count,
    pub(crate) outbox: VecDeque<EventEnvelope>,
    pub(crate) threads: BTreeMap<ThreadId, T>,
    pub(crate) reports: BTreeMap<RootId, ReportRevisions>,
    #[serde(skip)]
    pub(super) retired: GuardIndex,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct ReportRevisions {
    pub(crate) tree: Option<PositiveCount>,
    pub(crate) changes: Option<PositiveCount>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ThreadRecord {
    pub(crate) agent: Option<Agent>,
    pub(crate) instructions: Option<String>,
    pub(crate) conversation: Option<Conversation>,
    pub(crate) read_notices: BTreeMap<NoticeId, PositiveCount>,
    pub(crate) child_of: Option<TurnContext>,
    pub(crate) turns: BTreeMap<TurnId, TurnRecord>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum TurnRecord {
    Open(OpenTurn),
    Ended(PositiveCount),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct OpenTurn {
    pub(crate) messages: Vec<MessageId>,
    pub(crate) started_at: Option<Timestamp>,
    pub(crate) child_choice: Option<AgentChoice>,
}

impl State {
    pub(crate) fn new(stream_id: StreamId) -> Self {
        Self {
            format: FORMAT,
            stream_id,
            last_event: Count::ZERO,
            confirmed: Count::ZERO,
            outbox: VecDeque::new(),
            threads: BTreeMap::new(),
            reports: BTreeMap::new(),
            retired: BTreeMap::new(),
        }
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let state = match serde_json::from_slice::<Self>(bytes) {
            Ok(state) if state.format == FORMAT => state,
            _ => legacy::decode(bytes)?,
        };
        if state.last_event < state.confirmed
            || state.outbox.len() as u64 != state.last_event.get() - state.confirmed.get()
            || state.outbox.iter().enumerate().any(|(offset, event)| {
                event.header.stream_id != state.stream_id
                    || event.header.event_number.get() != state.confirmed.get() + offset as u64 + 1
            })
        {
            return Err(Error::InvalidState);
        }
        Ok(state)
    }

    pub(crate) fn turn(&self, turn: &TurnContext) -> Option<&TurnRecord> {
        self.threads.get(&turn.thread_id)?.turns.get(&turn.turn_id)
    }

    pub(crate) fn open_turn_mut(&mut self, turn: &TurnContext) -> Option<&mut OpenTurn> {
        match self
            .threads
            .get_mut(&turn.thread_id)?
            .turns
            .get_mut(&turn.turn_id)?
        {
            TurnRecord::Open(open) => Some(open),
            TurnRecord::Ended(_) => None,
        }
    }
}

impl ThreadRecord {
    pub(crate) fn new(agent: Option<Agent>, instructions: Option<String>) -> Self {
        Self {
            agent,
            instructions,
            conversation: None,
            read_notices: BTreeMap::new(),
            child_of: None,
            turns: BTreeMap::new(),
        }
    }
}
