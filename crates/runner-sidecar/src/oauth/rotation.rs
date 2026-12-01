//! Coordinate local waiters and hold the store lock until rotation is saved.

use std::collections::HashMap;
use std::sync::Arc;

use runner_protocol::wire::Timestamp;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::task::TaskTracker;

use crate::clock::Clock;
use crate::login_record::store_result;
use crate::logins::{LoginId, LoginStore, TokenLock, Tokens};

use super::LoginUnavailable;
use super::provider::{Refresh, RefreshRequest};

const REFRESH_EARLY_MS: i64 = 60_000;

pub(crate) struct OAuth {
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) store: Arc<dyn LoginStore>,
    refresher: Arc<dyn Refresh>,
    rotations: Arc<RotationMap>,
    jobs: TaskTracker,
}

type RotationMap = std::sync::Mutex<HashMap<LoginId, Arc<Mutex<RotationState>>>>;

struct RotationEntry {
    id: LoginId,
    map: Arc<RotationMap>,
    state: Arc<Mutex<RotationState>>,
}

impl Drop for RotationEntry {
    fn drop(&mut self) {
        if let Ok(mut rotations) = self.map.lock()
            && Arc::strong_count(&self.state) == 2
            && self.state.try_lock().is_ok_and(|state| state.is_idle())
        {
            rotations.remove(&self.id);
        }
    }
}

/// Release the mutex before the entry checks whether it can remove itself.
struct LockedRotation {
    state: OwnedMutexGuard<RotationState>,
    entry: RotationEntry,
}

#[derive(Default)]
struct RotationState {
    rejected: Vec<Tokens>,
    pending: Option<PendingSave>,
}

struct PendingSave {
    lock: Box<dyn TokenLock>,
    tokens: Tokens,
}

impl RotationState {
    fn is_idle(&self) -> bool {
        self.rejected.is_empty() && self.pending.is_none()
    }

    fn reject(&mut self, tokens: &Tokens) {
        if !self.rejected.contains(tokens) {
            self.rejected.push(tokens.clone());
        }
    }
}

impl OAuth {
    pub(crate) fn new(
        clock: Arc<dyn Clock>,
        refresher: Arc<dyn Refresh>,
        store: Arc<dyn LoginStore>,
    ) -> Self {
        Self {
            clock,
            store,
            refresher,
            rotations: Default::default(),
            jobs: TaskTracker::new(),
        }
    }

    pub(crate) async fn finish(&self) {
        self.jobs.close();
        self.jobs.wait().await;
    }

    pub(crate) async fn current(
        self: &Arc<Self>,
        id: &LoginId,
        spec: &RefreshRequest,
        observed: &Tokens,
    ) -> Result<Tokens, LoginUnavailable> {
        self.ensure(id, spec, observed, false).await
    }

    pub(crate) async fn refresh_after_rejection(
        self: &Arc<Self>,
        id: &LoginId,
        spec: &RefreshRequest,
        rejected: &Tokens,
    ) -> Result<Tokens, LoginUnavailable> {
        self.ensure(id, spec, rejected, true).await
    }

    pub(crate) async fn reject(&self, id: &LoginId, rejected: &Tokens) {
        if let Ok(entry) = self.entry(id) {
            entry.state.lock().await.reject(rejected);
        }
    }

    fn entry(&self, id: &LoginId) -> Result<RotationEntry, LoginUnavailable> {
        let mut rotations = self.rotations.lock().or(Err(LoginUnavailable))?;
        let state = rotations.entry(id.clone()).or_default().clone();
        Ok(RotationEntry {
            id: id.clone(),
            map: self.rotations.clone(),
            state,
        })
    }

    async fn ensure(
        self: &Arc<Self>,
        id: &LoginId,
        spec: &RefreshRequest,
        observed: &Tokens,
        rejected: bool,
    ) -> Result<Tokens, LoginUnavailable> {
        let entry = self.entry(id)?;
        let mut state = entry.state.clone().lock_owned().await;
        if rejected {
            state.reject(observed);
        }
        let now = self.clock.now().ok_or(LoginUnavailable)?;
        if state.is_idle() && renew_after(observed, now) {
            return Ok(observed.clone());
        }

        let services = self.clone();
        let mut rotation = LockedRotation { state, entry };
        let spec = spec.clone();
        let observed = observed.clone();
        self.jobs
            .spawn(async move { services.rotate(&mut rotation, &spec, &observed).await })
            .await
            .or(Err(LoginUnavailable))?
    }

    async fn rotate(
        &self,
        rotation: &mut LockedRotation,
        spec: &RefreshRequest,
        observed: &Tokens,
    ) -> Result<Tokens, LoginUnavailable> {
        let state = &mut rotation.state;
        if state.pending.is_none() {
            let lock = store_result(self.store.lock_tokens(&rotation.entry.id).await)?;
            let saved = store_result(lock.tokens().await)?;
            if !saved.valid() {
                tracing::warn!("Login store returned invalid tokens");
                return Err(LoginUnavailable);
            }
            state.rejected.retain(|rejected| rejected == &saved);
            let now = self.clock.now().ok_or(LoginUnavailable)?;
            if state.rejected.is_empty()
                && saved.expires_at > now
                && (&saved != observed || renew_after(&saved, now))
            {
                return Ok(saved);
            }
            let tokens = self.refresher.refresh(spec, &saved).await?;
            if !tokens.valid() {
                return Err(LoginUnavailable);
            }
            state.pending = Some(PendingSave { lock, tokens });
        }
        let pending = state.pending.as_mut().ok_or(LoginUnavailable)?;
        store_result(pending.lock.save(&pending.tokens).await)?;
        let saved = state.pending.take().ok_or(LoginUnavailable)?.tokens;
        state.rejected.clear();
        let now = self.clock.now().ok_or(LoginUnavailable)?;
        if saved.expires_at <= now {
            return Err(LoginUnavailable);
        }
        Ok(saved)
    }
}

fn renew_after(tokens: &Tokens, now: Timestamp) -> bool {
    tokens.expires_at.as_millis() - now.as_millis() > REFRESH_EARLY_MS
}
