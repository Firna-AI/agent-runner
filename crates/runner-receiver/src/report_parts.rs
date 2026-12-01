//! Validate file report revisions, multipart continuity, and entry counts.

use runner_protocol::files::reports::{FileSnapshot, FileTotals, FilesChanged, SnapshotReport};
use runner_protocol::ids::CommandId;
use runner_protocol::limits::{MAX_CHANGES_FILES, MAX_TREE_DELTA_CHANGES, MAX_TREE_ENTRIES};
use runner_protocol::refusals::RefusalReason;
use runner_protocol::wire::{Count, PositiveCount};
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct ReportParts {
    applied: Option<PositiveCount>,
    pending: Option<Pending>,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    revision: PositiveCount,
    part_count: PositiveCount,
    through_part: PositiveCount,
    items: usize,
    metadata: Metadata,
    #[serde(default)]
    refresh_command_id: Option<CommandId>,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
enum Metadata {
    Tree(Count),
    Changes {
        base_branch: Option<String>,
        display_base_branch: Option<String>,
        summary: FileTotals,
        omitted: FileTotals,
        unpushed_commits: Count,
        uncommitted_file_count: Count,
    },
}

impl ReportParts {
    pub(crate) fn accept_snapshot(
        &mut self,
        snapshot: &FileSnapshot,
    ) -> Result<bool, RefusalReason> {
        let part = &snapshot.part;
        let (metadata, items, limit) = Metadata::from_snapshot(&snapshot.report);
        if part.part_number > part.part_count
            || self.applied.is_some_and(|applied| part.revision <= applied)
        {
            return Err(RefusalReason::Invalid);
        }

        let total = if part.part_number == PositiveCount::ONE {
            if self
                .pending
                .as_ref()
                .is_some_and(|pending| part.revision <= pending.revision)
            {
                return Err(RefusalReason::Invalid);
            }
            items
        } else {
            let pending = self.pending.as_ref().ok_or(RefusalReason::Invalid)?;
            if part.revision != pending.revision
                || part.part_count != pending.part_count
                || part.part_number.get() != pending.through_part.get() + 1
                || metadata != pending.metadata
                || snapshot.refresh_command_id != pending.refresh_command_id
            {
                return Err(RefusalReason::Invalid);
            }
            pending.items + items
        };
        if total > limit {
            return Err(RefusalReason::Invalid);
        }

        let complete = part.part_number == part.part_count;
        if complete {
            self.applied = Some(part.revision);
            self.pending = None;
        } else {
            self.pending = Some(Pending {
                revision: part.revision,
                part_count: part.part_count,
                through_part: part.part_number,
                items: total,
                metadata,
                refresh_command_id: snapshot.refresh_command_id.clone(),
            });
        }
        Ok(complete)
    }

    pub(crate) fn accept_delta(&mut self, delta: &FilesChanged) -> Result<(), RefusalReason> {
        if self.pending.is_some()
            || self
                .applied
                .is_none_or(|applied| delta.revision.get() != applied.get() + 1)
            || delta.changes.len() > MAX_TREE_DELTA_CHANGES
        {
            return Err(RefusalReason::Invalid);
        }
        self.applied = Some(delta.revision);
        Ok(())
    }

    pub(crate) fn discard(&mut self, revision: Option<PositiveCount>) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| revision.is_none_or(|revision| revision >= pending.revision))
        {
            self.pending = None;
        }
    }
}

impl Metadata {
    fn from_snapshot(report: &SnapshotReport) -> (Self, usize, usize) {
        match report {
            SnapshotReport::Tree(tree) => (
                Self::Tree(tree.omitted_entry_count),
                tree.entries.len(),
                MAX_TREE_ENTRIES,
            ),
            SnapshotReport::Changes(changes) => (
                Self::Changes {
                    base_branch: changes.base_branch.clone(),
                    display_base_branch: changes.display_base_branch.clone(),
                    summary: changes.summary.clone(),
                    omitted: changes.omitted.clone(),
                    unpushed_commits: changes.unpushed_commits,
                    uncommitted_file_count: changes.uncommitted_file_count,
                },
                changes.files.len(),
                MAX_CHANGES_FILES,
            ),
        }
    }
}
