//! Private credential files and atomic refresh-token persistence.

use std::fs::{File, OpenOptions};
use std::io::BufReader;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::error::Error;
use crate::logins::{LoginStoreError, Tokens};
use crate::storage::replace_json;

pub(crate) struct CredentialFile {
    path: PathBuf,
    _lock: File,
    rotation: Arc<Mutex<()>>,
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
            Ok((
                Self {
                    path,
                    _lock: lock,
                    rotation: Default::default(),
                },
                tokens,
            ))
        })
        .await
        .or(Err(Error::Store))?
    }
    pub(crate) async fn lock_tokens(&self) -> OwnedMutexGuard<()> {
        self.rotation.clone().lock_owned().await
    }

    pub(crate) async fn save(&self, tokens: &Tokens) -> Result<(), LoginStoreError> {
        let path = self.path.clone();
        let tokens = tokens.clone();
        tokio::task::spawn_blocking(move || {
            replace_json(&path, &tokens).or(Err(LoginStoreError::Unavailable))
        })
        .await
        .or(Err(LoginStoreError::Unavailable))?
    }
}
