//! Local rotation rights, rejection markers, and pending durable saves.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_protocol::wire::Timestamp;
use sha2::{Digest as _, Sha256};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::error::LoginUnavailable;
use crate::logins::{LoginId, LoginStoreError, TokenLock, Tokens};

type RotationMap = std::sync::Mutex<HashMap<LoginId, Arc<RotationCell>>>;

#[derive(Default)]
struct RotationCell {
    state: Arc<Mutex<RotationState>>,
    retrying: AtomicBool,
}

#[derive(Default)]
pub(super) struct Rotations(Arc<RotationMap>);

impl Rotations {
    pub(super) fn entry(&self, id: LoginId) -> Result<RotationEntry, LoginUnavailable> {
        let mut rotations = self.0.lock().or(Err(LoginUnavailable))?;
        let cell = rotations.entry(id.clone()).or_default().clone();
        Ok(RotationEntry {
            id,
            map: self.0.clone(),
            cell,
        })
    }

    pub(super) fn prune(&self, now: Timestamp) {
        if let Ok(mut rotations) = self.0.lock() {
            rotations.retain(|_, cell| {
                let Ok(mut rotation) = cell.state.try_lock() else {
                    return true;
                };
                rotation.prune(now);
                Arc::strong_count(cell) != 1 || !rotation.is_idle()
            });
        }
    }
}

#[derive(Clone)]
pub(super) struct RotationEntry {
    pub(super) id: LoginId,
    map: Arc<RotationMap>,
    cell: Arc<RotationCell>,
}

impl RotationEntry {
    /// A pending save can refuse new use while its store write holds the mutex.
    pub(super) fn retrying(&self) -> bool {
        self.cell.retrying.load(Ordering::Acquire)
    }

    pub(super) async fn lock(self) -> LockedRotation {
        let state = self.cell.state.clone().lock_owned().await;
        LockedRotation { state, entry: self }
    }
}

impl Drop for RotationEntry {
    fn drop(&mut self) {
        if let Ok(mut rotations) = self.map.lock()
            && Arc::strong_count(&self.cell) == 2
            && self
                .cell
                .state
                .try_lock()
                .is_ok_and(|state| state.is_idle())
        {
            rotations.remove(&self.id);
        }
    }
}

/// Release the mutex before the entry checks whether it can remove itself.
pub(super) struct LockedRotation {
    pub(super) state: OwnedMutexGuard<RotationState>,
    pub(super) entry: RotationEntry,
}

impl LockedRotation {
    pub(super) fn set_pending(&mut self, pending: Option<PendingSave>) {
        self.state.pending = pending;
        self.entry
            .cell
            .retrying
            .store(self.state.pending.is_some(), Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct RotationState {
    rejected: HashMap<[u8; 32], Timestamp>,
    pub(super) pending: Option<PendingSave>,
}

pub(super) struct PendingSave {
    pub(super) lock: Box<dyn TokenLock>,
    pub(super) expected: Tokens,
    pub(super) tokens: Tokens,
}

impl PendingSave {
    pub(super) async fn save(&mut self) -> Result<(), LoginStoreError> {
        self.lock.save(&self.expected, &self.tokens).await
    }
}

impl RotationState {
    fn is_idle(&self) -> bool {
        self.rejected.is_empty() && self.pending.is_none()
    }

    pub(super) fn reject(&mut self, tokens: &Tokens, now: Timestamp) {
        if tokens.expires_at > now {
            self.rejected
                .entry(digest(tokens))
                .and_modify(|expiry| *expiry = (*expiry).max(tokens.expires_at))
                .or_insert(tokens.expires_at);
        }
    }

    pub(super) fn rejected(&self, tokens: &Tokens) -> bool {
        self.rejected.contains_key(&digest(tokens))
    }

    pub(super) fn permits(&self, tokens: &Tokens, now: Timestamp) -> bool {
        tokens.expires_at > now && !self.rejected(tokens)
    }

    pub(super) fn prune(&mut self, now: Timestamp) {
        self.rejected.retain(|_, expiry| *expiry > now);
    }
}

fn digest(tokens: &Tokens) -> [u8; 32] {
    Sha256::digest(tokens.access_token.expose()).into()
}

#[cfg(test)]
#[path = "_tests_/rotation_state_tests.rs"]
mod rotation_state_tests;
