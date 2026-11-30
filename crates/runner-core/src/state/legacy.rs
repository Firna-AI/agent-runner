//! Read unnumbered resend guards from version one of the state file.

use std::collections::{BTreeMap, BTreeSet};

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{NoticeId, TurnId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::Agent;
use serde::Deserialize;

use crate::agent::Conversation;
use crate::error::Error;

use super::guards::GuardKey;
use super::records::{OpenTurn, State, ThreadRecord, TurnRecord};

#[derive(Deserialize)]
struct LegacyThread {
    agent: Option<Agent>,
    instructions: Option<String>,
    conversation: Option<Conversation>,
    read_notices: BTreeSet<NoticeId>,
    child_of: Option<TurnContext>,
    turns: BTreeMap<TurnId, LegacyTurn>,
}

#[derive(Deserialize)]
enum LegacyTurn {
    Open(OpenTurn),
    Ended,
}

pub(super) fn decode(bytes: &[u8]) -> Result<State, Error> {
    let saved: State<LegacyThread> = serde_json::from_slice(bytes).or(Err(Error::InvalidState))?;
    if saved.format != 1 {
        return Err(Error::InvalidState);
    }
    let mut state = State::new(saved.stream_id);
    state.last_event = saved.last_event;
    state.confirmed = saved.confirmed;
    state.outbox = saved.outbox;
    state.reports = saved.reports;

    let mut answers = BTreeMap::new();
    for event in &state.outbox {
        let number = event.header.event_number;
        let end = match &event.event {
            Event::Builtin(BuiltinEvent::TurnCompleted(end)) => &end.turn,
            Event::Builtin(BuiltinEvent::TurnFailed(end)) => &end.turn,
            Event::Builtin(BuiltinEvent::NoticeRead(read)) => {
                for notice in &read.notice_ids {
                    answers.insert(
                        GuardKey::Notice(read.turn.thread_id.clone(), notice.clone()),
                        number,
                    );
                }
                continue;
            }
            _ => continue,
        };
        answers.insert(
            GuardKey::Turn(end.thread_id.clone(), end.turn_id.clone()),
            number,
        );
    }
    for (id, thread) in saved.threads {
        let turns: BTreeMap<_, _> = thread
            .turns
            .into_iter()
            .filter_map(|(turn, record)| {
                let record = match record {
                    LegacyTurn::Open(open) => TurnRecord::Open(open),
                    LegacyTurn::Ended => TurnRecord::Ended(
                        answers.remove(&GuardKey::Turn(id.clone(), turn.clone()))?,
                    ),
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
                let number = answers.remove(&GuardKey::Notice(id.clone(), notice.clone()))?;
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
