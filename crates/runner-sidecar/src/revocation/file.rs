//! The persistent file implementation of the turn revocation store.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, ErrorKind};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use runner_protocol::wire::Timestamp;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::storage::replace_json;

use super::{RevocationStore, RevocationStoreError, VerifiedToken};

#[derive(Clone)]
pub(crate) struct DenyList {
    live: Arc<Mutex<LiveRecords>>,
    writer: Arc<tokio::sync::Mutex<Writer>>,
    retention: Duration,
}

#[derive(Clone)]
struct LiveRecords {
    tokens: RevokedTokens,
    revision: u64,
}

struct Writer {
    file: Box<dyn WriteRevocations>,
    saved_revision: u64,
}

#[cfg_attr(test, unimock::unimock(api = WriteRevocationsMock))]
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

/// The persisted token digests and the highest pruned expiry.
#[derive(Clone, Default, Deserialize, Serialize)]
pub struct RevokedTokens {
    entries: BTreeMap<String, Timestamp>,
    expired_through: Option<Timestamp>,
}

impl RevokedTokens {
    fn permits_at(&self, token: &VerifiedToken, now: Timestamp) -> bool {
        let expires_at = token.claims().exp;
        now < expires_at
            && self
                .expired_through
                .is_none_or(|cutoff| cutoff < expires_at)
            && !self.entries.contains_key(token.digest())
    }

    fn prune(&mut self, now: Timestamp, retention: Duration) -> bool {
        let count = self.entries.len();
        let expired_through = &mut self.expired_through;
        self.entries.retain(|_, expiry| {
            let expired_for = u64::try_from(now.as_millis() - expiry.as_millis());
            if expired_for.is_ok_and(|ms| Duration::from_millis(ms) >= retention) {
                *expired_through = (*expired_through).max(Some(*expiry));
                return false;
            }
            true
        });
        self.entries.len() != count
    }

    fn revoke(&mut self, token: &VerifiedToken, retention: Duration) -> bool {
        let pruned = self.prune(token.checked_at(), retention);
        let expiry = token.claims().exp;
        let added = self.expired_through.is_none_or(|cutoff| cutoff < expiry)
            && self
                .entries
                .insert(token.digest().to_owned(), expiry)
                .is_none();
        pruned || added
    }
}

impl DenyList {
    fn new(
        tokens: RevokedTokens,
        file: Box<dyn WriteRevocations>,
        revision: u64,
        retention: Duration,
    ) -> Self {
        Self {
            live: Arc::new(Mutex::new(LiveRecords { tokens, revision })),
            writer: Arc::new(tokio::sync::Mutex::new(Writer {
                file,
                saved_revision: 0,
            })),
            retention,
        }
    }

    pub(crate) async fn open(
        path: PathBuf,
        now: Timestamp,
        retention: Duration,
    ) -> Result<Self, Error> {
        tokio::task::spawn_blocking(move || RevocationFile::open(path, now, retention))
            .await
            .or(Err(Error::Revocations))?
    }

    async fn save(&self, revision: u64) -> Result<(), Error> {
        let mut writer = self.writer.clone().lock_owned().await;
        if writer.saved_revision >= revision {
            return Ok(());
        }
        let snapshot = self.live.lock().or(Err(Error::Revocations))?.clone();
        tokio::task::spawn_blocking(move || {
            writer.file.write(&snapshot.tokens)?;
            writer.saved_revision = snapshot.revision;
            Ok(())
        })
        .await
        .or(Err(Error::Revocations))?
    }
}

#[async_trait::async_trait]
impl RevocationStore for DenyList {
    async fn permits(&self, token: &VerifiedToken) -> Result<bool, RevocationStoreError> {
        let live = self.live.lock().or(Err(RevocationStoreError))?;
        Ok(live.tokens.permits_at(token, token.checked_at()))
    }

    async fn revoke(&self, token: &VerifiedToken) -> Result<(), RevocationStoreError> {
        let revision = {
            let mut live = self.live.lock().or(Err(RevocationStoreError))?;
            if live.tokens.revoke(token, self.retention) {
                live.revision += 1;
            }
            live.revision
        };
        let list = self.clone();
        tokio::spawn(async move { list.save(revision).await })
            .await
            .or(Err(RevocationStoreError))?
            .or(Err(RevocationStoreError))
    }
}

impl RevocationFile {
    fn open(path: PathBuf, now: Timestamp, retention: Duration) -> Result<DenyList, Error> {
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
        let revision = u64::from(records.prune(now, retention));
        Ok(DenyList::new(
            records,
            Box::new(Self { path, _lock: lock }),
            revision,
            retention,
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
