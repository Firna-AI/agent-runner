//! Allocate one revision and partition a masked capture into file events.

use std::mem;

use runner_protocol::codec::encoded_size;
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::files::reports::{
    ChangesReport, FileSnapshot, ReportPart, SnapshotReport, TreeReport,
};
use runner_protocol::ids::{CommandId, RootId};
use runner_protocol::limits::MAX_FILE_EVENT_BYTES;
use runner_protocol::wire::{PositiveCount, Timestamp};
use serde::Serialize;

use crate::error::Error;

use super::records::State;

impl State {
    pub(crate) fn append_snapshot(
        &mut self,
        root_id: RootId,
        report: SnapshotReport,
        command_id: Option<CommandId>,
        time: Timestamp,
    ) -> Result<bool, Error> {
        let tree = matches!(report, SnapshotReport::Tree(_));
        let current = self
            .reports
            .get(&root_id)
            .and_then(|saved| if tree { saved.tree } else { saved.changes });
        let revision = match current {
            Some(current) => current.next()?,
            None => PositiveCount::ONE,
        };
        let part = ReportPart {
            root_id: root_id.clone(),
            revision,
            part_number: PositiveCount::ONE,
            part_count: PositiveCount::ONE,
        };
        let events = match report {
            SnapshotReport::Tree(mut report) => {
                let entries = mem::take(&mut report.entries);
                parts(part, &command_id, entries, |entries| {
                    SnapshotReport::Tree(TreeReport {
                        entries,
                        ..report.clone()
                    })
                })?
            }
            SnapshotReport::Changes(mut report) => {
                let files = mem::take(&mut report.files);
                parts(part, &command_id, files, |files| {
                    SnapshotReport::Changes(ChangesReport {
                        files,
                        ..report.clone()
                    })
                })?
            }
        };
        let Some(events) = events else {
            self.append_size_warning(time)?;
            return Ok(false);
        };
        for event in events {
            self.try_append(Event::Builtin(event), time)?;
        }
        let current = self.reports.entry(root_id).or_default();
        if tree {
            current.tree = Some(revision);
        } else {
            current.changes = Some(revision);
        }
        Ok(true)
    }
}

fn parts<T: Serialize>(
    mut header: ReportPart,
    command_id: &Option<CommandId>,
    rows: Vec<T>,
    body: impl Fn(Vec<T>) -> SnapshotReport,
) -> Result<Option<Vec<BuiltinEvent>>, Error> {
    let empty = BuiltinEvent::FileSnapshot(FileSnapshot {
        part: header.clone(),
        refresh_command_id: command_id.clone(),
        report: body(Vec::new()),
    });
    let base = encoded_size(&empty)?;
    let sizes = rows
        .iter()
        .map(encoded_size)
        .collect::<Result<Vec<_>, _>>()?;
    let Some(lengths) = part_lengths(base, &sizes) else {
        return Ok(None);
    };
    header.part_count = PositiveCount::new(lengths.len() as u64)?;
    let mut rows = rows.into_iter();
    let mut events = Vec::with_capacity(lengths.len());
    for (index, length) in lengths.into_iter().enumerate() {
        header.part_number = PositiveCount::new(index as u64 + 1)?;
        events.push(BuiltinEvent::FileSnapshot(FileSnapshot {
            part: header.clone(),
            refresh_command_id: command_id.clone(),
            report: body(rows.by_ref().take(length).collect()),
        }));
    }
    Ok(Some(events))
}

fn part_lengths(base: usize, sizes: &[usize]) -> Option<Vec<usize>> {
    let mut count_digits = 0;
    loop {
        let base = base + count_digits;
        if base > MAX_FILE_EVENT_BYTES {
            return None;
        }
        let mut lengths = vec![0];
        let mut bytes = base;
        for &size in sizes {
            let length = lengths.last_mut()?;
            let addition = size + usize::from(*length != 0);
            if bytes + addition <= MAX_FILE_EVENT_BYTES {
                bytes += addition;
                *length += 1;
            } else if *length == 0 {
                return None;
            } else {
                let next_number = lengths.len() + 1;
                bytes = base + extra_digits(next_number) + size;
                if bytes > MAX_FILE_EVENT_BYTES {
                    return None;
                }
                lengths.push(1);
            }
        }
        let required_digits = extra_digits(lengths.len());
        if required_digits == count_digits {
            return Some(lengths);
        }
        count_digits = required_digits;
    }
}

fn extra_digits(number: usize) -> usize {
    number.ilog10() as usize
}
