//! Coalesce native updates without dropping invalidation paths between scans.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

use runner_core::file_service::{FileUpdate, FileWarning};
use runner_core::protocol::ids::RootId;
use tokio::sync::Notify;

const MAX_PENDING_PATHS: usize = 4_096;

pub(crate) struct Pending {
    notifications: Mutex<Notifications>,
    ready: Notify,
    skill_root: Option<RootId>,
    skill_changes: Notify,
}

#[derive(Default)]
struct Notifications {
    roots: BTreeMap<RootId, Option<BTreeSet<String>>>,
    warnings: VecDeque<FileWarning>,
    ports: bool,
    skills: bool,
}

impl Pending {
    pub(crate) fn new(skill_root: Option<RootId>) -> Self {
        Self {
            skill_root,
            notifications: Mutex::default(),
            ready: Notify::new(),
            skill_changes: Notify::new(),
        }
    }

    pub(crate) async fn skill_changed(&self) {
        self.skill_changes.notified().await;
    }

    pub(crate) fn mark_skills_dirty(&self) {
        self.skill_changes.notify_one();
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn ports(&self) {
        if let Ok(mut pending) = self.notifications.lock() {
            pending.ports = true;
            self.ready.notify_one();
        }
    }

    pub(crate) fn skills(&self) {
        if let Ok(mut pending) = self.notifications.lock() {
            pending.skills = true;
            self.ready.notify_one();
        }
    }
    pub(crate) fn root(&self, id: &RootId, paths: Option<Vec<String>>) {
        if self.skill_root.as_ref() == Some(id)
            && paths.as_ref().is_none_or(|paths| {
                paths.iter().any(|path| {
                    [".claude", ".codex", ".agents"].iter().any(|dir| {
                        path == dir
                            || path.strip_prefix(dir).is_some_and(|tail| {
                                tail == "/skills" || tail.starts_with("/skills/")
                            })
                    })
                })
            })
        {
            self.mark_skills_dirty();
        }
        if let Ok(mut pending) = self.notifications.lock() {
            let entry = pending
                .roots
                .entry(id.clone())
                .or_insert_with(|| Some(BTreeSet::new()));
            match (entry.as_mut(), paths) {
                (Some(paths), Some(new)) => {
                    paths.extend(new);
                    if paths.len() > MAX_PENDING_PATHS {
                        *entry = None;
                    }
                }
                (_, None) => *entry = None,
                (None, Some(_)) => {}
            }
            self.ready.notify_one();
        }
    }

    pub(crate) fn warning(&self, warning: FileWarning) {
        if let Ok(mut pending) = self.notifications.lock() {
            pending.warnings.push_back(warning);
            self.ready.notify_one();
        }
    }

    pub(super) async fn next(&self) -> FileUpdate {
        loop {
            if let Some(update) = self.take() {
                return update;
            }
            self.ready.notified().await;
        }
    }

    fn take(&self) -> Option<FileUpdate> {
        let mut pending = self.notifications.lock().ok()?;
        if let Some(warning) = pending.warnings.pop_front() {
            return Some(FileUpdate::Warning(warning));
        }
        if std::mem::take(&mut pending.ports) {
            return Some(FileUpdate::Ports);
        }
        if std::mem::take(&mut pending.skills) {
            return Some(FileUpdate::Skills);
        }
        let (root_id, paths) = pending.roots.pop_first()?;
        Some(FileUpdate::Root {
            root_id,
            paths: paths.map(|paths| paths.into_iter().collect()),
        })
    }
}
