//! Coalesced notifications from native watches, with periodic recovery.

mod native;
mod pending;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use notify::event::ModifyKind;
use notify::{Event, EventKind};
use runner_core::file_service::{FileUpdate, FileUpdates, FileWarning, is_state_notification};
use runner_core::{RootSettings, async_trait};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::git::Git;
use crate::paths::{RootPath, valid_relative};

pub(crate) use pending::{Pending, SkillPaths};

use self::native::{NativeWatches, RootWatch, WatchPlatform};

const FALLBACK_INTERVAL: Duration = Duration::from_secs(10);

pub(crate) struct WatchFeed {
    pending: Arc<Pending>,
    tasks: Vec<JoinHandle<()>>,
    watching: Arc<AtomicBool>,
}

impl WatchFeed {
    pub(crate) fn new(
        roots: &[RootSettings],
        state: &Path,
        pending: Arc<Pending>,
        watching: Arc<AtomicBool>,
    ) -> Option<Self> {
        if watching.swap(true, Ordering::AcqRel) {
            return None;
        }
        let platform: Arc<dyn WatchPlatform> = Arc::new(NativeWatches);
        let state = absolute_state_file(state);
        let tasks = roots
            .iter()
            .map(|root| {
                let monitor = Monitor {
                    root: root.clone(),
                    state: state.clone(),
                    platform: platform.clone(),
                    pending: pending.clone(),
                };
                let failed = Arc::new(Notify::new());
                let native = monitor.start(failed.clone());
                tokio::spawn(monitor.run(native, failed))
            })
            .collect();
        Some(Self {
            pending,
            tasks,
            watching,
        })
    }

    pub(crate) fn task(&mut self, task: JoinHandle<()>) {
        self.tasks.push(task);
    }
}

impl Drop for WatchFeed {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        self.watching.store(false, Ordering::Release);
    }
}

#[async_trait]
impl FileUpdates for WatchFeed {
    async fn next(&mut self) -> Option<FileUpdate> {
        Some(self.pending.next().await)
    }
}

struct Monitor {
    root: RootSettings,
    state: Option<PathBuf>,
    platform: Arc<dyn WatchPlatform>,
    pending: Arc<Pending>,
}

impl Monitor {
    fn start(&self, failed: Arc<Notify>) -> Option<Box<dyn RootWatch>> {
        let root = RootPath::open(&self.root.path).ok()?;
        let mut locations = vec![root.path().to_owned()];
        if let Ok(Some(git)) = Git::open(&root) {
            for directory in [git.repo.path(), git.repo.commondir()] {
                if let Ok(directory) = directory.canonicalize()
                    && !locations.iter().any(|path| directory.starts_with(path))
                {
                    locations.push(directory);
                }
            }
        }
        let location = locations[0].clone();
        let watched = locations.clone();
        let pending = self.pending.clone();
        let root_id = self.root.id.clone();
        let state = self.state.clone();
        self.platform
            .watch(
                &locations,
                Box::new(move |event: notify::Result<Event>| {
                    let Ok(mut event) = event else {
                        failed.notify_one();
                        return;
                    };
                    if event.kind.is_access() {
                        return;
                    }
                    if let Some(state) = &state
                        && !event.paths.is_empty()
                    {
                        event
                            .paths
                            .retain(|path| !is_state_notification(state, path));
                        if event.paths.is_empty() {
                            return;
                        }
                    }
                    if matches!(
                        event.kind,
                        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
                    ) && event.paths.iter().any(|path| watched.contains(path))
                    {
                        failed.notify_one();
                    }
                    if event.need_rescan()
                        || event.paths.is_empty()
                        || event.paths.contains(&location)
                    {
                        pending.root(&root_id, None);
                    } else {
                        let paths = event
                            .paths
                            .iter()
                            .filter_map(|path| relative(&location, path))
                            .collect();
                        pending.root(&root_id, Some(paths));
                    }
                }),
            )
            .ok()
    }

    async fn run(self, mut watch: Option<Box<dyn RootWatch>>, failed: Arc<Notify>) {
        loop {
            if watch.is_some() {
                failed.notified().await;
                watch = None;
                self.pending.root(&self.root.id, None);
            }
            self.pending
                .warning(FileWarning::WatchUnavailable(self.root.id.clone()));
            while watch.is_none() {
                tokio::time::sleep(FALLBACK_INTERVAL).await;
                watch = self.start(failed.clone());
                self.pending.root(&self.root.id, None);
            }
        }
    }
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let path = path.strip_prefix(root).ok()?.to_str()?;
    valid_relative(path).then(|| path.to_owned())
}

fn absolute_state_file(state: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(state).ok()?;
    Some(
        absolute
            .parent()?
            .canonicalize()
            .ok()?
            .join(absolute.file_name()?),
    )
}
