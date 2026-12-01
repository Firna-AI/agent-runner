//! Full file reports, tree deltas, and changed files of a turn.

use serde::{Deserialize, Serialize};

use crate::ids::{CommandId, RootId};
use crate::wire::{Count, PositiveCount};

/// A file's Git change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeKind {
    /// A tracked file was added.
    Added,
    /// A file changed.
    Modified,
    /// A file was removed.
    Deleted,
    /// A file moved to a new path.
    Renamed,
    /// Git does not track the file.
    Untracked,
}

/// The kind of tree entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    /// A file.
    File,
    /// A directory.
    Directory,
}

/// One path in a file tree report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeEntry {
    /// The real path, relative to its root.
    pub path: String,
    /// The masked path when it differs from the real path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_path: Option<String>,
    /// The entry name.
    pub name: String,
    /// The kind of entry.
    pub kind: EntryKind,
    /// The Git change, or null.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub change: Option<ChangeKind>,
}

/// One file and its line totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    /// The real path, relative to its root.
    pub path: String,
    /// The masked path when it differs from the real path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_path: Option<String>,
    /// The previous path of a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<String>,
    /// The masked previous path of a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_display_path: Option<String>,
    /// The Git change.
    pub change: ChangeKind,
    /// The number of added lines.
    pub added: Count,
    /// The number of removed lines.
    pub removed: Count,
}

/// One changed file in a changes report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportChangedFile {
    /// The changed file.
    #[serde(flatten)]
    pub file: ChangedFile,
    /// Whether the index or work tree has changes for this file.
    pub uncommitted: bool,
}

/// One file changed by a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnChangedFile {
    /// The root of the changed file.
    pub root_id: RootId,
    /// The file that changed.
    #[serde(flatten)]
    pub file: ChangedFile,
}

/// Counts for a list of changed files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileTotals {
    /// The number of files.
    pub files: Count,
    /// The number of added lines.
    pub added: Count,
    /// The number of removed lines.
    pub removed: Count,
}

/// The scope, revision, and part position of a full report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportPart {
    /// The root of the report.
    pub root_id: RootId,
    /// The revision of this report kind.
    pub revision: PositiveCount,
    /// The one-based part number.
    pub part_number: PositiveCount,
    /// The fixed number of parts in this revision.
    pub part_count: PositiveCount,
}

/// The contents of one full tree report part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeReport {
    /// The tree entries in this part.
    pub entries: Vec<TreeEntry>,
    /// The number of entries omitted from the full report.
    pub omitted_entry_count: Count,
}

/// The contents of one full changes report part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangesReport {
    /// The real base branch, or null when no base is configured.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub base_branch: Option<String>,
    /// The masked base branch when it differs from the real branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_base_branch: Option<String>,
    /// The changed files in this part.
    pub files: Vec<ReportChangedFile>,
    /// The totals for the listed files of all parts.
    pub summary: FileTotals,
    /// The totals for the files left out.
    pub omitted: FileTotals,
    /// The commits that no remote branch holds.
    pub unpushed_commits: Count,
    /// The number of Git status entries.
    pub uncommitted_file_count: Count,
}

/// The report in a full snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "report", rename_all = "lowercase")]
pub enum SnapshotReport {
    /// A full tree report part.
    Tree(TreeReport),
    /// A full changes report part.
    Changes(ChangesReport),
}

/// Part of a full report for a root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSnapshot {
    /// The root, revision, and part identity.
    #[serde(flatten)]
    pub part: ReportPart,
    /// The refresh request this part answers, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_command_id: Option<CommandId>,
    /// The report data.
    #[serde(flatten)]
    pub report: SnapshotReport,
}

/// One operation in a tree delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum TreeChange {
    /// Add an entry or replace the current entry for its path.
    Upsert {
        /// The current entry.
        entry: TreeEntry,
    },
    /// Remove an entry from the tree.
    Remove {
        /// The real path to remove.
        path: String,
        /// The masked path when different.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_path: Option<String>,
    },
    /// Move an entry to another path.
    Move {
        /// The former real path.
        previous_path: String,
        /// The masked former path when different.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous_display_path: Option<String>,
        /// The entry at its new path.
        entry: TreeEntry,
    },
}

/// A tree delta for one root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesChanged {
    /// The root whose tree changed.
    pub root_id: RootId,
    /// The next tree revision.
    pub revision: PositiveCount,
    /// The operations that make up the delta.
    pub changes: Vec<TreeChange>,
    /// The new count of omitted entries, when it changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_entry_count: Option<Count>,
}

/// The last scan of a root failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesUnavailable {
    /// The root whose reports could not be refreshed.
    pub root_id: RootId,
}

/// A full report that the backend can request again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum RefreshReport {
    /// Refresh the full tree of one root.
    Tree {
        /// The root to scan.
        root_id: RootId,
    },
    /// Refresh the full changes report of one root.
    Changes {
        /// The root to scan.
        root_id: RootId,
    },
    /// Refresh the listening-port report.
    Ports,
    /// Refresh the skill report.
    Skills,
}

/// Request a fresh full report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportRefresh {
    /// The command identity.
    pub command_id: CommandId,
    /// The report to send again.
    #[serde(flatten)]
    pub report: RefreshReport,
}
