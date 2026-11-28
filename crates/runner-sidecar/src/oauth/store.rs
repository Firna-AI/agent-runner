//! Private credential files and atomic refresh-token persistence.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::NamedTempFile;

use crate::error::Error;

use super::{LoginUnavailable, Tokens};

#[cfg_attr(test, unimock::unimock(api = TokenStoreMock))]
#[async_trait::async_trait]
pub(crate) trait TokenStore: Send + Sync {
    async fn save(&self, tokens: Arc<Tokens>) -> Result<(), LoginUnavailable>;
}

pub(crate) struct CredentialFile {
    path: PathBuf,
    _lock: File,
}

impl CredentialFile {
    pub(crate) async fn open(path: PathBuf) -> Result<(Self, Tokens), Error> {
        tokio::task::spawn_blocking(move || {
            let path = path.canonicalize().or(Err(Error::Store))?;
            let mut lock_path = path.as_os_str().to_owned();
            lock_path.push(".lock");
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(lock_path)
                .or(Err(Error::Store))?;
            lock.try_lock().or(Err(Error::Store))?;
            let file = File::open(&path).or(Err(Error::Store))?;
            let metadata = file.metadata().or(Err(Error::Store))?;
            if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
                return Err(Error::Store);
            }
            let tokens = serde_json::from_reader(BufReader::new(file)).or(Err(Error::Store))?;
            Ok((Self { path, _lock: lock }, tokens))
        })
        .await
        .or(Err(Error::Store))?
    }
}

#[async_trait::async_trait]
impl TokenStore for CredentialFile {
    async fn save(&self, tokens: Arc<Tokens>) -> Result<(), LoginUnavailable> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || write(&path, &tokens))
            .await
            .or(Err(LoginUnavailable))?
    }
}

fn write(path: &Path, tokens: &Tokens) -> Result<(), LoginUnavailable> {
    let parent = path.parent().ok_or(LoginUnavailable)?;
    let directory = File::open(parent).or(Err(LoginUnavailable))?;
    let mut staged = NamedTempFile::new_in(parent).or(Err(LoginUnavailable))?;
    serde_json::to_writer(staged.as_file_mut(), tokens).or(Err(LoginUnavailable))?;
    staged.write_all(b"\n").or(Err(LoginUnavailable))?;
    staged.as_file().sync_all().or(Err(LoginUnavailable))?;
    staged.persist(path).or(Err(LoginUnavailable))?;
    directory.sync_all().or(Err(LoginUnavailable))
}
