//! Native watch adapters for Linux and macOS.

use std::path::PathBuf;

use notify::{Config, Event, RecursiveMode, Watcher};

#[cfg(target_os = "macos")]
use notify::FsEventWatcher;
#[cfg(target_os = "linux")]
use notify::INotifyWatcher;

#[cfg(target_os = "linux")]
type NativeWatcher = INotifyWatcher;
#[cfg(target_os = "macos")]
type NativeWatcher = FsEventWatcher;

type Handle = Box<dyn FnMut(notify::Result<Event>) + Send>;

pub(super) trait RootWatch: Send {}

pub(super) trait WatchPlatform: Send + Sync {
    fn watch(&self, paths: &[PathBuf], handler: Handle) -> notify::Result<Box<dyn RootWatch>>;
}

pub(super) struct NativeWatches;

impl RootWatch for NativeWatcher {}

impl WatchPlatform for NativeWatches {
    fn watch(&self, paths: &[PathBuf], handler: Handle) -> notify::Result<Box<dyn RootWatch>> {
        let mut watcher =
            NativeWatcher::new(handler, Config::default().with_follow_symlinks(false))?;
        for path in paths {
            watcher.watch(path, RecursiveMode::Recursive)?;
        }
        Ok(Box::new(watcher))
    }
}
