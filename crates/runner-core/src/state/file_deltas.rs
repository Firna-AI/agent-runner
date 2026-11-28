//! Allocate consecutive revisions for a filtered tree delta.

use std::mem;

use runner_protocol::codec::encoded_size;
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::files::reports::FilesChanged;
use runner_protocol::limits::{MAX_FILE_EVENT_BYTES, MAX_TREE_DELTA_CHANGES};
use runner_protocol::wire::{MAX_SAFE_INTEGER, PositiveCount, Timestamp};

use crate::error::Error;

use super::State;

impl State {
    pub(crate) fn append_tree_delta(
        &mut self,
        mut delta: FilesChanged,
        one_part: bool,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let Some(prior) = self
            .reports
            .get(&delta.root_id)
            .and_then(|report| report.tree)
        else {
            return Ok(false);
        };
        let changes = mem::take(&mut delta.changes);
        delta.revision = PositiveCount::new(MAX_SAFE_INTEGER)?;
        let base = encoded_size(&BuiltinEvent::FilesChanged(delta.clone()))?;
        if base > MAX_FILE_EVENT_BYTES {
            return Ok(false);
        }
        let mut packets = Vec::new();
        let mut bytes = base;
        for change in changes {
            let size = encoded_size(&change)?;
            if size + base > MAX_FILE_EVENT_BYTES {
                return Ok(false);
            }
            if delta.changes.len() == MAX_TREE_DELTA_CHANGES
                || bytes + size + usize::from(!delta.changes.is_empty()) > MAX_FILE_EVENT_BYTES
            {
                if one_part {
                    return Ok(false);
                }
                packets.push(mem::take(&mut delta.changes));
                bytes = base;
            }
            bytes += size + usize::from(!delta.changes.is_empty());
            delta.changes.push(change);
        }
        packets.push(mem::take(&mut delta.changes));
        let mut revision = prior;
        let root = delta.root_id;
        let last = packets.len() - 1;
        for (part, changes) in packets.into_iter().enumerate() {
            revision = revision.next()?;
            self.try_append(
                Event::Builtin(BuiltinEvent::FilesChanged(FilesChanged {
                    root_id: root.clone(),
                    revision,
                    changes,
                    omitted_entry_count: (part == last)
                        .then_some(delta.omitted_entry_count)
                        .flatten(),
                })),
                at,
            )?;
        }
        self.reports.entry(root).or_default().tree = Some(revision);
        Ok(true)
    }
}
