//! Private process files and isolated, persistent conversation storage.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{self, Path, PathBuf};

use runner_core::AgentError;
use serde::Serialize;
use tempfile::{Builder, TempDir};

pub(crate) struct Storage {
    base: PathBuf,
    _lock: File,
    #[cfg(feature = "live")]
    _temporary: Option<TempDir>,
}

impl Storage {
    pub(crate) async fn open(state_file: &Path, enabled: bool) -> Result<Option<Self>, AgentError> {
        let mut name = path::absolute(state_file)
            .or(Err(AgentError::Failed))?
            .into_os_string();
        name.push(".agents");
        tokio::task::spawn_blocking(move || {
            let base = PathBuf::from(name);
            if !enabled {
                match fs::symlink_metadata(&base) {
                    Ok(_) => {}
                    Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                    Err(_) => return Err(AgentError::Failed),
                }
            }
            Self::prepare(base).map(Some)
        })
        .await
        .or(Err(AgentError::Failed))?
    }

    fn prepare(base: PathBuf) -> Result<Self, AgentError> {
        if let Some(parent) = base.parent() {
            fs::create_dir_all(parent).or(Err(AgentError::Failed))?;
        }
        private_dir(&base)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(base.join("lock"))
            .or(Err(AgentError::Failed))?;
        lock.try_lock().or(Err(AgentError::Failed))?;
        let turns = base.join("turns");
        match fs::remove_dir_all(&turns) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(AgentError::Failed),
        }
        private_dir(&turns)?;
        Ok(Self {
            base,
            _lock: lock,
            #[cfg(feature = "live")]
            _temporary: None,
        })
    }

    #[cfg(feature = "live")]
    pub(crate) fn ephemeral() -> Result<Self, AgentError> {
        let directory = tempfile::tempdir().or(Err(AgentError::Failed))?;
        let mut storage = Self::prepare(directory.path().join("agent"))?;
        storage._temporary = Some(directory);
        Ok(storage)
    }

    pub(crate) fn temporary(&self) -> Result<TempDir, AgentError> {
        Builder::new()
            .prefix("process-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(self.base.join("turns"))
            .or(Err(AgentError::Failed))
    }

    pub(crate) fn home(&self, name: &str) -> Result<PathBuf, AgentError> {
        let path = self.base.join(name);
        private_dir(&path)?;
        Ok(path)
    }
}

pub(crate) fn private_dir(path: &Path) -> Result<(), AgentError> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path).or(Err(AgentError::Failed))?;
            if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
                return Err(AgentError::Failed);
            }
            Ok(())
        }
        Err(_) => Err(AgentError::Failed),
    }
}

pub(crate) fn write(path: &Path, bytes: &[u8]) -> Result<(), AgentError> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .or(Err(AgentError::Failed))
}

pub(crate) fn json(path: &Path, value: &impl Serialize) -> Result<(), AgentError> {
    write(
        path,
        &serde_json::to_vec(value).or(Err(AgentError::Failed))?,
    )
}
