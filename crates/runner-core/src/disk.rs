//! Atomic state replacement for the filesystem and in-process hosts.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tempfile::Builder;
use tokio::task;

use crate::error::DiskError;
use crate::file_service::STATE_STAGING_PREFIX;

/// Exclusive storage of one runner's serialized state.
#[cfg_attr(test, unimock::unimock(api = DiskMock))]
#[async_trait]
pub trait Disk: Send + Sync {
    /// Read the committed bytes, or `None` for a new runner.
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError>;
    /// Atomically replace all bytes and make them durable before returning.
    /// Report an ambiguous outcome as `CommitUncertain`.
    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError>;
}

/// An exclusively locked state file with atomic filesystem replacement.
pub struct FileDisk(Arc<LockedFile>);

struct LockedFile {
    path: PathBuf,
    directory: File,
    _lock: File,
}

impl FileDisk {
    /// Open a state location and hold its sibling lock for this disk's lifetime.
    pub async fn open(path: PathBuf) -> Result<Self, DiskError> {
        match task::spawn_blocking(move || LockedFile::open(path)).await {
            Ok(result) => Ok(Self(Arc::new(result?))),
            Err(_) => Err(DiskError::Read),
        }
    }
}

impl LockedFile {
    fn open(path: PathBuf) -> Result<Self, DiskError> {
        let parent = parent(&path);
        let name = path.file_name().ok_or(DiskError::Read)?;
        let mut lock_name = name.to_os_string();
        lock_name.push(".lock");
        fs::create_dir_all(parent).or(Err(DiskError::Read))?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(parent.join(lock_name))
            .or(Err(DiskError::Read))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(DiskError::InUse),
            Err(std::fs::TryLockError::Error(_)) => return Err(DiskError::Read),
        }
        let directory = File::open(parent).or(Err(DiskError::Read))?;
        Ok(Self {
            path,
            directory,
            _lock: lock,
        })
    }

    fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err(DiskError::Read),
        }
    }

    fn save(&self, bytes: &[u8]) -> Result<(), DiskError> {
        let mut temp = Builder::new()
            .prefix(STATE_STAGING_PREFIX)
            .tempfile_in(parent(&self.path))
            .or(Err(DiskError::Write))?;
        temp.write_all(bytes).or(Err(DiskError::Write))?;
        temp.as_file().sync_all().or(Err(DiskError::Write))?;
        temp.persist(&self.path).or(Err(DiskError::Write))?;
        self.directory
            .sync_all()
            .or(Err(DiskError::CommitUncertain))
    }
}

#[async_trait]
impl Disk for FileDisk {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        let file = self.0.clone();
        task::spawn_blocking(move || file.load())
            .await
            .or(Err(DiskError::Read))?
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        let file = self.0.clone();
        task::spawn_blocking(move || file.save(&bytes))
            .await
            .or(Err(DiskError::CommitUncertain))?
    }
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Process-local storage for embedded runs and tests.
#[derive(Default)]
pub struct MemoryDisk(Mutex<Option<Vec<u8>>>);

#[async_trait]
impl Disk for MemoryDisk {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        Ok(self.0.lock().or(Err(DiskError::Read))?.clone())
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        *self.0.lock().or(Err(DiskError::Write))? = Some(bytes);
        Ok(())
    }
}
