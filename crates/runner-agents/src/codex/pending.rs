//! Keep early child notifications in arrival order until their run can be linked.

use std::collections::{BTreeMap, VecDeque};

use super::wire::Notification;

const MAX_PENDING_NOTIFICATIONS: usize = 256;
type RunKey = (String, String);

#[derive(Default)]
pub(super) struct Pending {
    arrival: VecDeque<RunKey>,
    events: BTreeMap<RunKey, VecDeque<Notification>>,
}

impl Pending {
    pub(super) fn push(&mut self, key: RunKey, event: Notification) {
        if self.arrival.len() == MAX_PENDING_NOTIFICATIONS {
            self.remove(0);
        }
        self.arrival.push_back(key.clone());
        self.events.entry(key).or_default().push_back(event);
    }

    pub(super) fn next(&mut self, can_route: impl Fn(&str, &str) -> bool) -> Option<Notification> {
        let index = self
            .arrival
            .iter()
            .position(|(thread, turn)| can_route(thread, turn))?;
        self.remove(index)
    }

    fn remove(&mut self, index: usize) -> Option<Notification> {
        let key = self.arrival.remove(index)?;
        let events = self.events.get_mut(&key)?;
        let event = events.pop_front();
        if events.is_empty() {
            self.events.remove(&key);
        }
        event
    }
}
