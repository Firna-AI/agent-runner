//! Collect tree entries and select a bounded set by their real paths.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;

use runner_core::file_service::TreeCapture;
use runner_core::protocol::files::reports::{
    ChangeKind, ChangesReport, EntryKind, TreeEntry, TreeReport,
};
use runner_core::protocol::limits::{MAX_CHANGES_FILES, MAX_CONTEXT_ENTRIES, MAX_TREE_ENTRIES};
use rustix::fs::FileType;

use crate::error::{Error, Result, count};
use crate::git::WorkingPaths;
use crate::paths::{RootPath, git_name, read_directory};

pub(crate) const CONTEXT: &str = ".context";

pub(crate) fn is_context(path: &str) -> bool {
    path == CONTEXT || path.starts_with(".context/")
}

pub(crate) fn collect(
    root: &RootPath,
    git: Option<(&WorkingPaths, &ChangesReport)>,
    context: bool,
) -> Result<TreeCapture> {
    let mut entries = BTreeMap::new();
    let mut priority = BTreeSet::new();
    if let Some((paths, changes)) = git {
        for path in paths.tracked.keys().chain(&paths.untracked) {
            insert_work_tree_entry(root.path(), path, &mut entries)?;
        }
        if context
            && let Ok(meta) = root.path().join(CONTEXT).symlink_metadata()
            && meta.is_dir()
        {
            insert(&mut entries, CONTEXT, EntryKind::Directory);
            directory(root.path(), &root.path().join(CONTEXT), &mut entries)?;
        }
        for (index, changed) in changes.files.iter().enumerate() {
            let path = &changed.file.path;
            if let Some(entry) = entries.get_mut(path)
                && (entry.kind != EntryKind::Directory
                    || changed.file.change != ChangeKind::Deleted)
            {
                entry.change = Some(changed.file.change);
            }
            if index < MAX_CHANGES_FILES {
                prioritize(path, &entries, &mut priority);
            }
        }
    } else {
        directory(root.path(), root.path(), &mut entries)?;
    }
    let full = entries.len();
    if full > MAX_TREE_ENTRIES {
        let mut room = MAX_TREE_ENTRIES - priority.len();
        if context {
            room -= take_entries(
                &entries,
                &mut priority,
                room.min(MAX_CONTEXT_ENTRIES),
                is_context,
            );
            room -= take_entries(&entries, &mut priority, room, |path| !is_context(path));
        }
        take_entries(&entries, &mut priority, room, |_| true);
        entries.retain(|path, _| priority.contains(path));
    }
    let fingerprints = entries
        .values()
        .filter(|entry| entry.kind == EntryKind::File)
        .filter_map(|entry| Some((entry.path.clone(), root.file_fingerprint(&entry.path).ok()?)))
        .collect();
    Ok(TreeCapture {
        report: TreeReport {
            omitted_entry_count: count((full - entries.len()) as u64),
            entries: entries.into_values().collect(),
        },
        fingerprints,
        old_blobs: BTreeMap::new(),
    })
}

fn prioritize(path: &str, entries: &BTreeMap<String, TreeEntry>, selected: &mut BTreeSet<String>) {
    let mut pending = Vec::new();
    let mut parent = Some(path);
    while let Some(path) = parent {
        if entries.contains_key(path) && !selected.contains(path) {
            pending.push(path.to_owned());
        }
        parent = path.rsplit_once('/').map(|(parent, _)| parent);
    }
    if pending.len() <= MAX_TREE_ENTRIES - selected.len() {
        selected.extend(pending);
    }
}

fn take_entries(
    entries: &BTreeMap<String, TreeEntry>,
    selected: &mut BTreeSet<String>,
    room: usize,
    include: impl Fn(&str) -> bool,
) -> usize {
    let mut kept = 0;
    for path in entries.keys().filter(|path| include(path)) {
        if kept == room {
            break;
        }
        kept += usize::from(selected.insert(path.clone()));
    }
    kept
}

fn insert_work_tree_entry(
    root: &Path,
    path: &str,
    entries: &mut BTreeMap<String, TreeEntry>,
) -> Result<()> {
    let mut prefix = root.to_path_buf();
    let mut relative = String::new();
    for (index, name) in path.split('/').enumerate() {
        if index > 0 {
            relative.push('/');
        }
        relative.push_str(name);
        prefix.push(name);
        if let Some(entry) = entries.get(&relative) {
            if entry.kind == EntryKind::Directory {
                continue;
            }
            break;
        }
        let info = match prefix.symlink_metadata() {
            Ok(info) => info,
            Err(error) if error.kind() == ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        };
        if info.is_dir() {
            insert(entries, &relative, EntryKind::Directory);
        } else {
            insert(entries, &relative, EntryKind::File);
            break;
        }
    }
    Ok(())
}

fn directory(
    root: &Path,
    directory: &Path,
    entries: &mut BTreeMap<String, TreeEntry>,
) -> Result<()> {
    let mut pending = vec![directory.to_owned()];
    while let Some(path) = pending.pop() {
        for (name, kind) in read_directory(&path)? {
            if git_name(&name) {
                continue;
            }
            let path = path.join(name);
            let Some(relative) = path
                .strip_prefix(root)
                .or(Err(Error::Unavailable))?
                .to_str()
            else {
                continue;
            };
            if kind == FileType::Directory {
                insert(entries, relative, EntryKind::Directory);
                pending.push(path);
            } else {
                insert(entries, relative, EntryKind::File);
            }
        }
    }
    Ok(())
}

fn insert(entries: &mut BTreeMap<String, TreeEntry>, path: &str, kind: EntryKind) {
    entries.entry(path.to_owned()).or_insert_with(|| TreeEntry {
        path: path.to_owned(),
        display_path: None,
        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        kind,
        change: None,
    });
}
