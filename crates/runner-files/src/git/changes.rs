//! Capture complete Git changes with independent work tree and remote counts.

use std::collections::{BTreeMap, BTreeSet};

use git2::{Delta, Diff, DiffDelta, Patch, Status, StatusOptions};
use runner_core::protocol::files::reports::{
    ChangeKind, ChangedFile, ChangesReport, FileTotals, ReportChangedFile,
};
use runner_core::protocol::limits::MAX_CHANGES_FILES;

use crate::error::{Result, count};
use crate::tree::is_context;

use super::{Git, git_path};

pub(crate) struct WorkingPaths {
    pub(crate) tracked: BTreeMap<String, u32>,
    pub(crate) untracked: BTreeSet<String>,
    dirty: BTreeSet<String>,
    status_count: usize,
}

pub(crate) struct GitChanges {
    pub(crate) report: ChangesReport,
    pub(crate) old_blobs: BTreeMap<String, String>,
}

impl Git {
    pub(crate) fn working_paths(&self) -> Result<WorkingPaths> {
        let mut options = StatusOptions::new();
        options
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .renames_head_to_index(true)
            .update_index(false);
        let statuses = self.repo.statuses(Some(&mut options))?;
        let mut untracked = BTreeSet::new();
        let mut dirty = BTreeSet::new();
        for entry in statuses.iter() {
            if let Some(path) = git_path(entry.path_bytes()) {
                if entry.status().contains(Status::WT_NEW) {
                    untracked.insert(path.to_owned());
                }
                dirty.insert(path.to_owned());
            }
            for change in [entry.head_to_index(), entry.index_to_workdir()]
                .into_iter()
                .flatten()
            {
                dirty.extend(
                    [
                        change.old_file().path_bytes(),
                        change.new_file().path_bytes(),
                    ]
                    .into_iter()
                    .flatten()
                    .filter_map(git_path)
                    .map(str::to_owned),
                );
            }
        }
        let tracked = self
            .repo
            .index()?
            .iter()
            .filter_map(|entry| Some((git_path(&entry.path)?.to_owned(), entry.mode)))
            .collect();
        Ok(WorkingPaths {
            tracked,
            untracked,
            dirty,
            status_count: statuses.len(),
        })
    }

    pub(crate) fn changes(
        &self,
        configured: Option<&str>,
        paths: &WorkingPaths,
        context: bool,
    ) -> Result<GitChanges> {
        let (base_branch, base) = self.base(None, configured)?;
        let diff = self.comparison(base.as_ref())?;
        let mut files = Vec::new();
        let mut old_blobs = BTreeMap::new();
        for (index, delta) in diff.deltas().enumerate() {
            let Some(file) = changed_file(&diff, index, &delta)? else {
                continue;
            };
            if context && file.change == ChangeKind::Untracked && is_context(&file.path) {
                continue;
            }
            let old = delta.old_file().id();
            if !old.is_zero() {
                old_blobs.insert(file.path.clone(), old.to_string());
            }
            let uncommitted = paths.dirty.contains(&file.path)
                || file
                    .previous_path
                    .as_ref()
                    .is_some_and(|path| paths.dirty.contains(path));
            files.push(ReportChangedFile { file, uncommitted });
        }
        files.sort_by(|left, right| {
            right
                .uncommitted
                .cmp(&left.uncommitted)
                .then_with(|| left.file.path.cmp(&right.file.path))
        });
        let unpushed = if base.is_some() {
            let mut commits = self.repo.revwalk()?;
            commits.push_head()?;
            commits.hide_glob("refs/remotes/*")?;
            commits.try_fold(0, |count, commit| commit.map(|_| count + 1))?
        } else {
            0
        };
        Ok(GitChanges {
            report: ChangesReport {
                base_branch,
                display_base_branch: None,
                summary: totals(&files),
                files,
                omitted: totals(&[]),
                unpushed_commits: count(unpushed),
                uncommitted_file_count: count(paths.status_count as u64),
            },
            old_blobs,
        })
    }
}

pub(crate) fn select_changes(report: &mut ChangesReport) {
    let cut = report.files.len().min(MAX_CHANGES_FILES);
    report.omitted = totals(&report.files[cut..]);
    report.files.truncate(cut);
    report.summary = totals(&report.files);
}

pub(super) fn changed_file(
    diff: &Diff<'_>,
    index: usize,
    delta: &DiffDelta<'_>,
) -> Result<Option<ChangedFile>> {
    let change = match delta.status() {
        Delta::Added => ChangeKind::Added,
        Delta::Untracked => ChangeKind::Untracked,
        Delta::Modified | Delta::Typechange | Delta::Conflicted => ChangeKind::Modified,
        Delta::Deleted => ChangeKind::Deleted,
        Delta::Renamed => ChangeKind::Renamed,
        _ => return Ok(None),
    };
    let Some(path) = delta.new_file().path_bytes().and_then(git_path) else {
        return Ok(None);
    };
    let previous_path = (change == ChangeKind::Renamed)
        .then(|| {
            delta
                .old_file()
                .path_bytes()
                .and_then(git_path)
                .map(str::to_owned)
        })
        .flatten();
    let (_, added, removed) = match Patch::from_diff(diff, index)? {
        Some(patch) => patch.line_stats()?,
        None => (0, 0, 0),
    };
    Ok(Some(ChangedFile {
        path: path.to_owned(),
        previous_path,
        change,
        display_path: None,
        previous_display_path: None,
        added: count(added as u64),
        removed: count(removed as u64),
    }))
}

fn totals(files: &[ReportChangedFile]) -> FileTotals {
    FileTotals {
        files: count(files.len() as u64),
        added: count(files.iter().fold(0u64, |sum, entry| {
            sum.saturating_add(entry.file.added.get())
        })),
        removed: count(files.iter().fold(0u64, |sum, entry| {
            sum.saturating_add(entry.file.removed.get())
        })),
    }
}
