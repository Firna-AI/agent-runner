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

pub(crate) struct DenyList {
    records: Mutex<RevokedTokens>,
    writer: Arc<Mutex<Writer>>,
}

struct Writer {
    file: Box<dyn WriteRevocations>,
    dirty: bool,
}

trait WriteRevocations: Send + Sync {
    fn write(&self, records: &RevokedTokens) -> Result<(), Error>;
}

struct RevocationFile {
    path: PathBuf,
    _lock: File,
}

impl WriteRevocations for RevocationFile {
    fn write(&self, records: &RevokedTokens) -> Result<(), Error> {
        replace_json(&self.path, records).or(Err(Error::Revocations))
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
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

    fn revoke(&mut self, token: Verified) -> bool {
        let pruned = self.prune(token.checked_at);
        let expiry = token.claims.exp;
        let added = self.expired_through.is_none_or(|cutoff| cutoff < expiry)
            && self.entries.insert(token.fingerprint, expiry).is_none();
        pruned || added
    }
}

impl DenyList {
    fn new(records: RevokedTokens, file: Box<dyn WriteRevocations>, dirty: bool) -> Self {
        Self {
            records: Mutex::new(records),
            writer: Arc::new(Mutex::new(Writer { file, dirty })),
        }
    }

    pub(crate) async fn open(path: PathBuf, now: Timestamp) -> Result<Self, Error> {
        tokio::task::spawn_blocking(move || RevocationFile::open(path, now))
            .await
            .or(Err(Error::Revocations))?
    }

    pub(crate) async fn permits(&self, token: &Verified, clock: &dyn Clock) -> bool {
        let records = self.records.lock().await;
        clock
            .now()
            .is_some_and(|now| records.permits_at(token, now))
    }

    /// Deny the token in memory before syncing it to disk.
    /// The owned writer lock orders snapshots even if the caller disconnects mid-write.
    pub(crate) async fn revoke(&self, token: Verified) -> Result<(), Error> {
        let mut writer = self.writer.clone().lock_owned().await;
        let snapshot = {
            let mut records = self.records.lock().await;
            writer.dirty |= records.revoke(token);
            if !writer.dirty {
                return Ok(());
            }
            records.clone()
        };
        tokio::task::spawn_blocking(move || {
            writer.file.write(&snapshot)?;
            writer.dirty = false;
            Ok(())
        })
        .await
        .or(Err(Error::Revocations))?
    }
}

impl RevocationFile {
    fn open(path: PathBuf, now: Timestamp) -> Result<DenyList, Error> {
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
        Ok(DenyList::new(
            records,
            Box::new(Self { path, _lock: lock }),
            dirty,
        ))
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
