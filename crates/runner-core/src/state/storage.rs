//! Store numbered guards with the field shapes that earlier releases can read.

use std::collections::{BTreeMap, BTreeSet};

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{NoticeId, TurnId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::Agent;
use runner_protocol::wire::PositiveCount;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use crate::agent::Conversation;
use crate::error::Error;

use super::guards::GuardKey;
use super::records::{ChildStart, EndedTurn, FORMAT, OpenTurn, State, ThreadRecord, TurnRecord};

#[derive(Deserialize)]
struct StoredThread {
    agent: Option<Agent>,
    instructions: Option<String>,
    conversation: Option<Conversation>,
    read_notices: BTreeSet<NoticeId>,
    child_of: Option<TurnContext>,
    turns: BTreeMap<TurnId, StoredTurn<OpenTurn>>,
    #[serde(default)]
    turn_answers: BTreeMap<TurnId, EndedTurn>,
    #[serde(default)]
    notice_answers: BTreeMap<NoticeId, PositiveCount>,
}

#[derive(Deserialize, Serialize)]
enum StoredTurn<T> {
    Open(T),
    Ended,
}

#[derive(Default)]
struct OldAnswers {
    numbers: BTreeMap<GuardKey, PositiveCount>,
    starts: BTreeMap<GuardKey, ChildStart>,
}

impl Serialize for ThreadRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut turns = BTreeMap::new();
        let mut answers = BTreeMap::new();
        for (id, record) in &self.turns {
            let stored = match record {
                TurnRecord::Open(open) => StoredTurn::Open(open),
                TurnRecord::Ended(end) => {
                    answers.insert(id, end);
                    StoredTurn::Ended
                }
            };
            turns.insert(id, stored);
        }
        let mut record = serializer.serialize_struct("ThreadRecord", 8)?;
        record.serialize_field("agent", &self.agent)?;
        record.serialize_field("instructions", &self.instructions)?;
        record.serialize_field("conversation", &self.conversation)?;
        record.serialize_field("child_of", &self.child_of)?;
        record.serialize_field("turns", &turns)?;
        record.serialize_field(
            "read_notices",
            &self.read_notices.keys().collect::<Vec<_>>(),
        )?;
        record.serialize_field("turn_answers", &answers)?;
        record.serialize_field("notice_answers", &self.read_notices)?;
        record.end()
    }
}

pub(super) fn decode(bytes: &[u8]) -> Result<State, Error> {
    let saved: State<StoredThread> = serde_json::from_slice(bytes).or(Err(Error::InvalidState))?;
    if saved.format != FORMAT {
        return Err(Error::InvalidState);
    }
    let mut state = State::new(saved.stream_id);
    state.last_event = saved.last_event;
    state.confirmed = saved.confirmed;
    state.outbox = saved.outbox;
    state.reports = saved.reports;
    let needs_old_answers = saved.threads.values().any(|thread| {
        thread
            .read_notices
            .iter()
            .any(|id| !thread.notice_answers.contains_key(id))
            || thread.turns.iter().any(|(id, turn)| {
                matches!(turn, StoredTurn::Ended) && !thread.turn_answers.contains_key(id)
            })
    });
    let mut old_answers = if needs_old_answers {
        index_answers(&state)
    } else {
        OldAnswers::default()
    };
    for (id, mut thread) in saved.threads {
        let turns: BTreeMap<_, _> = thread
            .turns
            .into_iter()
            .filter_map(|(turn, record)| {
                let record = match record {
                    StoredTurn::Open(open) => TurnRecord::Open(open),
                    StoredTurn::Ended => {
                        let answer = thread.turn_answers.remove(&turn).or_else(|| {
                            let key = GuardKey::Turn(id.clone(), turn.clone());
                            let event_number = old_answers.numbers.remove(&key)?;
                            let child_start = thread
                                .child_of
                                .as_ref()
                                .and_then(|_| old_answers.starts.remove(&key));
                            Some(EndedTurn {
                                event_number,
                                child_start,
                            })
                        })?;
                        TurnRecord::Ended(answer)
                    }
                };
                Some((turn, record))
            })
            .collect();
        if thread.child_of.is_some() && turns.is_empty() {
            continue;
        }
        let read_notices = thread
            .read_notices
            .into_iter()
            .filter_map(|notice| {
                let number = thread.notice_answers.remove(&notice).or_else(|| {
                    old_answers
                        .numbers
                        .remove(&GuardKey::Notice(id.clone(), notice.clone()))
                })?;
                Some((notice, number))
            })
            .collect();
        state.threads.insert(
            id,
            ThreadRecord {
                agent: thread.agent,
                instructions: thread.instructions,
                conversation: thread.conversation,
                read_notices,
                child_of: thread.child_of,
                turns,
            },
        );
    }
    Ok(state)
}

fn index_answers(state: &State) -> OldAnswers {
    let mut answers = OldAnswers::default();
    for event in &state.outbox {
        let number = event.header.event_number;
        let end = match &event.event {
            Event::Builtin(BuiltinEvent::TurnCompleted(end)) => &end.turn,
            Event::Builtin(BuiltinEvent::TurnFailed(end)) => &end.turn,
            Event::Builtin(BuiltinEvent::TurnStarted(start)) => {
                answers.starts.insert(
                    GuardKey::Turn(start.turn.thread_id.clone(), start.turn.turn_id.clone()),
                    ChildStart {
                        choice: start.choice.clone(),
                        started_at: start.started_at,
                    },
                );
                continue;
            }
            Event::Builtin(BuiltinEvent::NoticeRead(read)) => {
                for notice in &read.notice_ids {
                    answers.numbers.insert(
                        GuardKey::Notice(read.turn.thread_id.clone(), notice.clone()),
                        number,
                    );
                }
                continue;
            }
            _ => continue,
        };
        answers.numbers.insert(
            GuardKey::Turn(end.thread_id.clone(), end.turn_id.clone()),
            number,
        );
    }
    answers
}
