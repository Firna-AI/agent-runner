//! Accept the first live reply and remove pending calls when their wait ends.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use runner_protocol::wire::Timestamp;
use tokio::sync::oneshot;

use crate::error::Error;
use crate::services::Clock;

use super::registry::Session;

pub(super) struct Pending<Id, Reply>(Mutex<BTreeMap<Id, Entry<Reply>>>);

struct Entry<Reply> {
    session: Arc<Session>,
    expires: Option<Timestamp>,
    reply: oneshot::Sender<Reply>,
}

pub(super) struct Wait<'a, Id: Ord, Reply> {
    pending: &'a Pending<Id, Reply>,
    id: Id,
    pub(super) receive: oneshot::Receiver<Reply>,
}

impl<Id, Reply> Default for Pending<Id, Reply> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<Id: Clone + Ord, Reply> Pending<Id, Reply> {
    pub(super) fn begin(
        &self,
        id: Id,
        session: Arc<Session>,
        expires: Option<Timestamp>,
    ) -> Result<Wait<'_, Id, Reply>, Error> {
        let (reply, receive) = oneshot::channel();
        let mut entries = self.0.lock().or(Err(Error::Task))?;
        match entries.entry(id.clone()) {
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Entry {
                session,
                expires,
                reply,
            }),
            std::collections::btree_map::Entry::Occupied(_) => return Err(Error::Task),
        };
        Ok(Wait {
            pending: self,
            id,
            receive,
        })
    }

    pub(super) fn answer(
        &self,
        id: &Id,
        clock: &dyn Clock,
        reply: impl FnOnce() -> Reply,
    ) -> Result<(), Error> {
        let Some(entry) = self.0.lock().or(Err(Error::Task))?.remove(id) else {
            return Ok(());
        };
        if entry.session.is_ended() || entry.reply.is_closed() {
            return Ok(());
        }
        if let Some(expires) = entry.expires
            && clock.now()? >= expires
        {
            return Ok(());
        }
        let _ = entry.reply.send(reply());
        Ok(())
    }
}

impl<Id: Ord, Reply> Drop for Wait<'_, Id, Reply> {
    fn drop(&mut self) {
        if let Ok(mut entries) = self.pending.0.lock() {
            entries.remove(&self.id);
        }
    }
}

#[cfg(test)]
#[path = "../_tests_/approval_tests.rs"]
mod approval_tests;
