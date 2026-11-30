//! Turn-token revocation and its persistent deny list.

mod client;

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, ErrorKind};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use runner_protocol::wire::Timestamp;
use tokio::sync::Mutex;

use crate::clock::Clock;
use crate::error::Error;
use crate::storage::replace_json;
use crate::token::Verified;

pub use self::client::{Client, Unavailable};

pub(crate) const PATH: &str = "/v1/turn/revoke";

pub(crate) struct DenyList(Arc<Mutex<Store>>);

struct Store {
    path: PathBuf,
    _lock: File,
    entries: BTreeMap<String, Timestamp>,
    dirty: bool,
}

impl DenyList {
    pub(crate) async fn open(path: PathBuf, now: Timestamp) -> Result<Self, Error> {
        let store = tokio::task::spawn_blocking(move || Store::open(path, now))
            .await
            .or(Err(Error::Revocations))??;
        Ok(Self(Arc::new(Mutex::new(store))))
    }

    pub(crate) async fn permits(&self, token: &Verified, clock: &dyn Clock) -> bool {
        let store = self.0.lock().await;
        clock
            .now()
            .is_some_and(|now| permits_at(&store.entries, token, now))
    }

    pub(crate) async fn revoke(&self, token: Verified) -> Result<(), Error> {
        let mut store = self.0.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || store.revoke(token))
            .await
            .or(Err(Error::Revocations))?
    }
}

impl Store {
    fn open(path: PathBuf, now: Timestamp) -> Result<Self, Error> {
        let mut lock_path = path.as_os_str().to_owned();
        lock_path.push(".lock");
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(lock_path)
            .or(Err(Error::Revocations))?;
        lock.try_lock().or(Err(Error::Revocations))?;
        let mut entries = read_entries(&path)?;
        let count = entries.len();
        entries.retain(|_, expiry| *expiry > now);
        Ok(Self {
            path,
            _lock: lock,
            dirty: entries.len() != count,
            entries,
        })
    }

    fn revoke(&mut self, token: Verified) -> Result<(), Error> {
        let count = self.entries.len();
        self.entries.retain(|_, expiry| *expiry > token.checked_at);
        self.dirty |= self.entries.len() != count;
        self.dirty |= self
            .entries
            .insert(token.fingerprint, token.claims.exp)
            .is_none();
        if self.dirty {
            replace_json(&self.path, &self.entries).or(Err(Error::Revocations))?;
            self.dirty = false;
        }
        Ok(())
    }
}

fn read_entries(path: &Path) -> Result<BTreeMap<String, Timestamp>, Error> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(_) => return Err(Error::Revocations),
    };
    let metadata = file.metadata().or(Err(Error::Revocations))?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(Error::Revocations);
    }
    serde_json::from_reader(BufReader::new(file)).or(Err(Error::Revocations))
}

fn permits_at(entries: &BTreeMap<String, Timestamp>, token: &Verified, now: Timestamp) -> bool {
    now < token.claims.exp && !entries.contains_key(&token.fingerprint)
}

#[cfg(test)]
#[path = "_tests_/expiry_tests.rs"]
mod expiry_tests;
