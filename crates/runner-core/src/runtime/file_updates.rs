//! Serialize watch refreshes with explicit snapshots and diff the selected tree.

use std::collections::{BTreeMap, BTreeSet};
use std::future::pending;
use std::sync::Arc;

use runner_protocol::files::reports::{ChangesReport, EntryKind, RefreshReport, TreeChange};
use runner_protocol::ids::RootId;
use runner_protocol::optional_reports::{ListeningPort, Skill};

use crate::error::Error;
use crate::file_service::{FileUpdate, FileUpdates, FileWarning, TreeCapture};
use crate::link::Negotiated;

use super::Shared;

pub(super) struct FileRuntime {
    source: Option<Box<dyn FileUpdates>>,
    connection: Option<Arc<Negotiated>>,
    pub(super) history: FileHistory,
}

#[derive(Default)]
pub(super) struct FileHistory {
    pub(super) trees: BTreeMap<RootId, TreeCapture>,
    pub(super) changes: BTreeMap<RootId, ChangesReport>,
    pub(super) ports: Option<Vec<ListeningPort>>,
    pub(super) skills: Option<(Vec<Skill>, Vec<Skill>)>,
}

impl FileRuntime {
    pub(super) fn new(shared: &Shared) -> Self {
        Self {
            source: shared.services.files.operations().updates(),
            connection: None,
            history: FileHistory::default(),
        }
    }

    pub(super) fn connected(&mut self, connection: Arc<Negotiated>) {
        self.connection = Some(connection);
        self.history = FileHistory::default();
    }

    pub(super) async fn next(&mut self) -> FileUpdate {
        if self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.open())
            && let Some(source) = &mut self.source
        {
            if let Some(update) = source.next().await {
                return update;
            }
            self.source = None;
        }
        pending().await
    }

    pub(super) async fn publish(
        &mut self,
        shared: &Shared,
        update: FileUpdate,
    ) -> Result<(), Error> {
        let Some(connection) = self
            .connection
            .clone()
            .filter(|connection| connection.open())
        else {
            return Ok(());
        };
        match update {
            FileUpdate::Ports => {
                shared
                    .optional_report(connection, &mut self.history, &RefreshReport::Ports)
                    .await
            }
            FileUpdate::Skills => {
                shared
                    .optional_report(connection, &mut self.history, &RefreshReport::Skills)
                    .await
            }
            FileUpdate::Root { root_id, paths } => {
                shared
                    .watch_report(connection, &mut self.history, &root_id, paths.as_deref())
                    .await
            }
            FileUpdate::Warning(warning) => {
                let (code, message) = match warning {
                    FileWarning::WatchUnavailable(_) => (
                        "watch_unavailable",
                        "A native root watch failed. The runner will scan that root periodically.",
                    ),
                    FileWarning::ContextUnavailable => (
                        "context_unavailable",
                        "The context folder could not be set up.",
                    ),
                    FileWarning::OrgSkillsUnavailable => (
                        "org_skills_unavailable",
                        "The organization skill repository could not be copied.",
                    ),
                };
                shared.warn(code, message, None, None).await
            }
        }
    }
}

pub(super) fn tree_delta(
    before: &TreeCapture,
    after: &TreeCapture,
    changes: Option<&ChangesReport>,
    paths: &[String],
) -> Vec<TreeChange> {
    let touched: BTreeSet<_> = paths
        .iter()
        .chain(changed_inputs(&before.fingerprints, &after.fingerprints))
        .chain(changed_inputs(&before.old_blobs, &after.old_blobs))
        .collect();
    let before: BTreeMap<_, _> = before
        .report
        .entries
        .iter()
        .map(|entry| (&entry.path, entry))
        .collect();
    let after: BTreeMap<_, _> = after
        .report
        .entries
        .iter()
        .map(|entry| (&entry.path, entry))
        .collect();
    let directories: BTreeSet<_> = paths
        .iter()
        .filter(|path| {
            [before.get(path), after.get(path)]
                .into_iter()
                .flatten()
                .any(|entry| entry.kind == EntryKind::Directory)
        })
        .map(String::as_str)
        .collect();
    let moves: BTreeMap<_, _> = changes
        .into_iter()
        .flat_map(|report| &report.files)
        .filter_map(|change| {
            let from = change.file.previous_path.as_ref()?;
            let to = &change.file.path;
            (before.contains_key(from)
                && !after.contains_key(from)
                && !before.contains_key(to)
                && after.contains_key(to))
            .then_some((from, to))
        })
        .collect();
    let targets: BTreeSet<_> = moves.values().copied().collect();
    let paths: BTreeSet<_> = before
        .keys()
        .chain(after.keys())
        .copied()
        .chain(touched.iter().copied())
        .collect();
    paths
        .into_iter()
        .filter_map(|path| {
            if let Some(to) = moves.get(path) {
                return Some(TreeChange::Move {
                    previous_path: path.clone(),
                    previous_display_path: None,
                    entry: (*after.get(to)?).clone(),
                });
            }
            if targets.contains(path) {
                return None;
            }
            let previous = before.get(path);
            let current = after.get(path);
            let scope_changed = touched.contains(path)
                || path
                    .match_indices('/')
                    .any(|(offset, _)| directories.contains(&path[..offset]));
            if previous == current && !scope_changed {
                return None;
            }
            Some(match current {
                Some(entry) => TreeChange::Upsert {
                    entry: (*entry).clone(),
                },
                None => TreeChange::Remove {
                    path: path.clone(),
                    display_path: None,
                },
            })
        })
        .collect()
}

fn changed_inputs<'a, T: Eq>(
    before: &'a BTreeMap<String, T>,
    after: &'a BTreeMap<String, T>,
) -> impl Iterator<Item = &'a String> {
    before
        .iter()
        .filter(|(path, value)| after.get(*path) != Some(*value))
        .map(|(path, _)| path)
        .chain(after.keys().filter(|path| !before.contains_key(*path)))
}
