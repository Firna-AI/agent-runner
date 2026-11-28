//! One durable rotation at a time for each credential file.

pub(crate) mod provider;
pub(crate) mod store;

use std::sync::Arc;

use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::Timestamp;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_util::task::TaskTracker;

use crate::clock::Clock;

use self::provider::{Refresh, RefreshRequest};
use self::store::TokenStore;

const REFRESH_EARLY_MS: i64 = 60_000;

/// A login could not be refreshed or saved.
#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/oauth] login unavailable")]
pub struct LoginUnavailable;

/// The credentials and expiry saved as one rotation.
#[derive(Deserialize, Serialize)]
pub struct Tokens {
    pub(crate) access_token: SensitiveString,
    pub(crate) refresh_token: SensitiveString,
    pub(crate) expires_at: Timestamp,
}

impl Tokens {
    fn validate(&self) -> Result<(), LoginUnavailable> {
        if !valid_secret(&self.access_token) || !valid_secret(&self.refresh_token) {
            return Err(LoginUnavailable);
        }
        Ok(())
    }
}

pub(crate) fn valid_secret(secret: &SensitiveString) -> bool {
    !secret.expose().is_empty() && secret.expose().bytes().all(|byte| byte.is_ascii_graphic())
}

pub(crate) struct OAuth {
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) refresher: Arc<dyn Refresh>,
    jobs: TaskTracker,
}

impl OAuth {
    pub(crate) fn new(clock: Arc<dyn Clock>, refresher: Arc<dyn Refresh>) -> Self {
        Self {
            clock,
            refresher,
            jobs: TaskTracker::new(),
        }
    }

    pub(crate) async fn finish(&self) {
        self.jobs.close();
        self.jobs.wait().await;
    }
}

#[derive(Clone)]
pub(crate) struct Login {
    spec: Arc<RefreshRequest>,
    file: Arc<dyn TokenStore>,
    state: Arc<Mutex<State>>,
}

struct State {
    current: Arc<Tokens>,
    rejected: bool,
    pending: Option<Arc<Tokens>>,
}

impl Login {
    pub(crate) fn new(
        spec: RefreshRequest,
        file: Arc<dyn TokenStore>,
        tokens: Tokens,
    ) -> Result<Self, LoginUnavailable> {
        tokens.validate()?;
        Ok(Self {
            spec: Arc::new(spec),
            file,
            state: Arc::new(Mutex::new(State {
                current: Arc::new(tokens),
                rejected: false,
                pending: None,
            })),
        })
    }

    pub(crate) async fn current(
        &self,
        oauth: &Arc<OAuth>,
    ) -> Result<Arc<Tokens>, LoginUnavailable> {
        self.ensure(oauth, None).await
    }

    pub(crate) async fn refresh_after_rejection(
        &self,
        oauth: &Arc<OAuth>,
        sent: &Arc<Tokens>,
    ) -> Result<Arc<Tokens>, LoginUnavailable> {
        self.ensure(oauth, Some(sent)).await
    }

    pub(crate) async fn reject(&self, sent: &Arc<Tokens>) {
        let mut state = self.state.lock().await;
        state.rejected |= Arc::ptr_eq(&state.current, sent);
    }

    async fn ensure(
        &self,
        oauth: &Arc<OAuth>,
        rejected: Option<&Arc<Tokens>>,
    ) -> Result<Arc<Tokens>, LoginUnavailable> {
        let mut state = self.state.clone().lock_owned().await;
        let now = oauth.clock.now().ok_or(LoginUnavailable)?;
        state.rejected |= rejected.is_some_and(|sent| Arc::ptr_eq(&state.current, sent));
        if !state.rejected
            && state.pending.is_none()
            && state.current.expires_at.as_millis() > now.as_millis() + REFRESH_EARLY_MS
        {
            return Ok(state.current.clone());
        }

        let login = self.clone();
        let services = oauth.clone();
        oauth
            .jobs
            .spawn(async move { login.rotate(&services, &mut state).await })
            .await
            .or(Err(LoginUnavailable))?
    }

    async fn rotate(
        &self,
        oauth: &OAuth,
        state: &mut State,
    ) -> Result<Arc<Tokens>, LoginUnavailable> {
        if state.pending.is_none() {
            let tokens = oauth
                .refresher
                .refresh(&self.spec, &state.current.refresh_token)
                .await?;
            tokens.validate()?;
            state.pending = Some(Arc::new(tokens));
        }
        let fresh = state.pending.as_ref().ok_or(LoginUnavailable)?;
        self.file.save(fresh.clone()).await?;
        state.current = fresh.clone();
        state.pending = None;
        state.rejected = false;
        let now = oauth.clock.now().ok_or(LoginUnavailable)?;
        if state.current.expires_at <= now {
            return Err(LoginUnavailable);
        }
        Ok(state.current.clone())
    }
}

#[cfg(test)]
#[path = "_tests_/rotation_tests.rs"]
mod rotation_tests;
