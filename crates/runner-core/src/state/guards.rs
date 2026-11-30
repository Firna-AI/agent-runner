//! Keep a retired answer visible to commands received before its confirmation.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{NoticeId, ThreadId, TurnId};
use runner_protocol::turn_events::{NoticeRead, TurnContext};
use runner_protocol::turns::Notice;
use runner_protocol::wire::{Count, PositiveCount, Timestamp};

use crate::error::Error;

use super::records::{State, TurnRecord};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum GuardKey {
    Turn(ThreadId, TurnId),
    Notice(ThreadId, NoticeId),
}

pub(super) type GuardIndex = BTreeMap<GuardKey, Weak<()>>;

#[derive(Clone, Default)]
pub(super) struct PendingGuards(pub(super) Arc<Mutex<GuardIndex>>);

impl PendingGuards {
    pub(super) fn pin(&self, keys: Vec<GuardKey>) -> Result<Vec<Arc<()>>, Error> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let mut index = self.0.lock().or(Err(Error::Task))?;
        index.retain(|_, pin| pin.strong_count() != 0);
        Ok(keys
            .into_iter()
            .map(|key| {
                let slot = index.entry(key).or_default();
                slot.upgrade().unwrap_or_else(|| {
                    let pin = Arc::new(());
                    *slot = Arc::downgrade(&pin);
                    pin
                })
            })
            .collect())
    }
}

impl State {
    pub(crate) fn is_ended(&self, turn: &TurnContext) -> bool {
        matches!(self.turn(turn), Some(TurnRecord::Ended(_)))
            || self.is_retired(&GuardKey::Turn(
                turn.thread_id.clone(),
                turn.turn_id.clone(),
            ))
    }

    pub(crate) fn knows_turn(&self, turn: &TurnContext) -> bool {
        self.turn(turn).is_some()
            || self.is_retired(&GuardKey::Turn(
                turn.thread_id.clone(),
                turn.turn_id.clone(),
            ))
    }

    /// Keep the command's notes that have no saved or still-pinned read receipt.
    pub(crate) fn unread_notices(
        &self,
        thread: &ThreadId,
        mut notices: Vec<Notice>,
    ) -> Vec<Notice> {
        notices.retain(|note| !self.has_read_notice(thread, &note.id));
        notices
    }

    /// Append a read receipt once and keep its event number until confirmation.
    pub(crate) fn record_notice_read(
        &mut self,
        turn: &TurnContext,
        notice: NoticeId,
        at: Timestamp,
    ) -> Result<bool, Error> {
        if self.has_read_notice(&turn.thread_id, &notice) {
            return Ok(false);
        }
        self.try_append(
            Event::Builtin(BuiltinEvent::NoticeRead(NoticeRead {
                turn: turn.clone(),
                notice_ids: vec![notice.clone()],
            })),
            at,
        )?;
        let number = PositiveCount::new(self.last_event.get())?;
        self.threads
            .get_mut(&turn.thread_id)
            .ok_or(Error::InvalidState)?
            .read_notices
            .insert(notice, number);
        Ok(true)
    }

    fn has_read_notice(&self, thread: &ThreadId, notice: &NoticeId) -> bool {
        self.threads
            .get(thread)
            .is_some_and(|record| record.read_notices.contains_key(notice))
            || self.is_retired(&GuardKey::Notice(thread.clone(), notice.clone()))
    }

    fn is_retired(&self, key: &GuardKey) -> bool {
        self.retired
            .get(key)
            .is_some_and(|pin| pin.strong_count() != 0)
    }

    pub(super) fn prune_guards(&mut self, through: Count, pending: &GuardIndex) {
        self.retired.retain(|_, pin| pin.strong_count() != 0);
        self.threads.retain(|thread, record| {
            record.turns.retain(|turn, entry| {
                let TurnRecord::Ended(end) = entry else {
                    return true;
                };
                if end.event_number.get() > through.get() {
                    return true;
                }
                retire(
                    &mut self.retired,
                    pending,
                    GuardKey::Turn(thread.clone(), turn.clone()),
                );
                false
            });
            record.read_notices.retain(|notice, number| {
                if number.get() > through.get() {
                    return true;
                }
                retire(
                    &mut self.retired,
                    pending,
                    GuardKey::Notice(thread.clone(), notice.clone()),
                );
                false
            });
            record.child_of.is_none() || !record.turns.is_empty()
        });
    }

    pub(super) fn renumber_guards(
        &mut self,
        old_confirmed: Count,
        prefix: Count,
    ) -> Result<(), Error> {
        let move_number = |number: &mut PositiveCount| -> Result<(), Error> {
            let offset = number
                .get()
                .checked_sub(old_confirmed.get())
                .ok_or(Error::InvalidState)?;
            *number = PositiveCount::new(prefix.get() + offset)?;
            Ok(())
        };
        for thread in self.threads.values_mut() {
            for turn in thread.turns.values_mut() {
                if let TurnRecord::Ended(end) = turn {
                    move_number(&mut end.event_number)?;
                }
            }
            for number in thread.read_notices.values_mut() {
                move_number(number)?;
            }
        }
        Ok(())
    }
}

fn retire(retired: &mut GuardIndex, pending: &GuardIndex, key: GuardKey) {
    if let Some(pin) = pending.get(&key).filter(|pin| pin.strong_count() != 0) {
        retired.insert(key, pin.clone());
    }
}
