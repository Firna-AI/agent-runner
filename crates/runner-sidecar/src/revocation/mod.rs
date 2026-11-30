//! Turn-token revocation and its persistent deny list.

mod client;

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, ErrorKind};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use runner_protocol::wire::Timestamp;
use serde::{Deserialize, Serialize};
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
    records: RevokedTokens,
    dirty: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct RevokedTokens {
    entries: BTreeMap<String, Timestamp>,
    expired_through: Option<Timestamp>,
}

impl RevokedTokens {
    fn permits_at(&self, token: &Verified, now: Timestamp) -> bool {
        let expires_at = token.claims.exp;
        now < expires_at
            && self
                .expired_through
                .is_none_or(|cutoff| cutoff < expires_at)
            && !self.entries.contains_key(&token.fingerprint)
    }

    fn prune(&mut self, now: Timestamp) -> bool {
        let count = self.entries.len();
        let expired_through = &mut self.expired_through;
        self.entries.retain(|_, expiry| {
            if *expiry <= now {
                *expired_through = (*expired_through).max(Some(*expiry));
                return false;
            }
            true
        });
        self.entries.len() != count
    }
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
            .is_some_and(|now| store.records.permits_at(token, now))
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
        let mut records = read_records(&path)?;
        let dirty = records.prune(now);
        Ok(Self {
            path,
            _lock: lock,
            records,
            dirty,
        })
    }

    fn revoke(&mut self, token: Verified) -> Result<(), Error> {
        self.dirty |= self.records.prune(token.checked_at);
        let expiry = token.claims.exp;
        if self
            .records
            .expired_through
            .is_none_or(|cutoff| cutoff < expiry)
        {
            self.dirty |= self
                .records
                .entries
                .insert(token.fingerprint, expiry)
                .is_none();
        }
        if self.dirty {
            replace_json(&self.path, &self.records).or(Err(Error::Revocations))?;
            self.dirty = false;
        }
        Ok(())
    }
}

fn read_records(path: &Path) -> Result<RevokedTokens, Error> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(RevokedTokens::default()),
        Err(_) => return Err(Error::Revocations),
    };
    let metadata = file.metadata().or(Err(Error::Revocations))?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(Error::Revocations);
    }
    serde_json::from_reader(BufReader::new(file)).or(Err(Error::Revocations))
}

#[cfg(test)]
#[path = "_tests_/expiry_tests.rs"]
mod expiry_tests;
