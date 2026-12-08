//! Select a whole login under the local mutex and rotate it under the store right.

use std::sync::Arc;
use std::time::Duration;

use runner_protocol::wire::Timestamp;
use tokio::time::{Instant, timeout_at};

use crate::clock::Clock;
use crate::error::LoginUnavailable;
use crate::jobs::Jobs;
use crate::login_record::store_result;
use crate::logins::{GitHubLogin, LoginId, LoginRefusal, LoginStore, LoginStoreError, ModelLogin};
use crate::warning::Warning;

use super::provider::{Refresh, RefreshError};
use super::record::OAuthLogin;
use super::rotation_state::{LockedRotation, PendingSave, Rotations};

const REFRESH_EARLY_MS: i64 = 60_000;
const ROTATION_WAIT: Duration = Duration::from_secs(60);

pub(crate) struct OAuth {
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) store: Arc<dyn LoginStore>,
    refresher: Arc<dyn Refresh>,
    pub(super) rotations: Rotations,
    pub(super) jobs: Jobs,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum SelectError {
    #[error("[runner-sidecar/oauth] login missing")]
    UnknownLogin,
    #[error("[runner-sidecar/oauth] login kind or agent changed")]
    ChangedKind,
    #[error("[runner-sidecar/oauth] login unavailable")]
    Unavailable,
}

impl From<LoginUnavailable> for SelectError {
    fn from(_: LoginUnavailable) -> Self {
        Self::Unavailable
    }
}

impl OAuth {
    pub(crate) fn new(
        clock: Arc<dyn Clock>,
        refresher: Arc<dyn Refresh>,
        store: Arc<dyn LoginStore>,
        jobs: Jobs,
    ) -> Self {
        Self {
            clock,
            store,
            refresher,
            rotations: Rotations::default(),
            jobs,
        }
    }

    pub(crate) async fn model(
        self: &Arc<Self>,
        id: &str,
        observed: &ModelLogin,
        rejected: bool,
    ) -> Result<ModelLogin, SelectError> {
        let id = LoginId::Model(id.to_owned());
        match self.select(id, Some(observed), rejected).await? {
            OAuthLogin::Model(login) => Ok(login),
            OAuthLogin::GitHub(_) => Err(SelectError::Unavailable),
        }
    }

    pub(crate) async fn github(
        self: &Arc<Self>,
        id: &str,
    ) -> Result<GitHubLogin, LoginUnavailable> {
        let id = LoginId::GitHub(id.to_owned());
        match self
            .select(id, None, false)
            .await
            .or(Err(LoginUnavailable))?
        {
            OAuthLogin::GitHub(login) => Ok(login),
            OAuthLogin::Model(_) => Err(LoginUnavailable),
        }
    }

    pub(crate) async fn reject(&self, id: &str, login: &ModelLogin) {
        let id = LoginId::Model(id.to_owned());
        self.report_refusal(id.clone(), LoginRefusal::UnauthorizedAfterRefresh);
        if let Some(tokens) = login.oauth_tokens()
            && let Ok(entry) = self.rotations.entry(id)
        {
            let mut rotation = entry.lock().await;
            if let Some(now) = self.clock.now() {
                rotation.state.prune(now);
                rotation.state.reject(tokens, now);
            }
        }
    }

    pub(super) async fn select(
        self: &Arc<Self>,
        id: LoginId,
        observed: Option<&ModelLogin>,
        rejected: bool,
    ) -> Result<OAuthLogin, SelectError> {
        let entry = self.rotations.entry(id)?;
        if entry.retrying() {
            if let Some(observed) = observed {
                OAuthLogin::read(&*self.store, &entry.id)
                    .await?
                    .matching_model(observed)?;
            }
            return Err(SelectError::Unavailable);
        }
        let deadline = Instant::now() + ROTATION_WAIT;
        let mut rotation = timeout_at(deadline, entry.lock())
            .await
            .or(Err(LoginUnavailable))?;
        let login = OAuthLogin::read(&*self.store, &rotation.entry.id).await;
        let now = self.clock.now().ok_or(LoginUnavailable)?;
        rotation.state.prune(now);
        let login = login?;
        if let Some(observed) = observed {
            let current = login.matching_model(observed)?;
            if rejected {
                if !observed.same_oauth_settings(current) {
                    return Err(SelectError::Unavailable);
                }
                if let Some(tokens) = observed.oauth_tokens() {
                    rotation.state.reject(tokens, now);
                }
            }
        }
        if rotation.state.pending.is_some() {
            return Err(SelectError::Unavailable);
        }
        let Some(tokens) = login.tokens() else {
            return Ok(login);
        };
        if rotation.state.permits(tokens, now) && renew_after(tokens.expires_at, now) {
            return Ok(login);
        }

        let oauth = self.clone();
        self.jobs
            .tracker
            .spawn(async move { oauth.rotate(rotation, login, deadline).await })
            .await
            .or(Err(LoginUnavailable))?
    }

    async fn rotate(
        self: &Arc<Self>,
        mut rotation: LockedRotation,
        observed: OAuthLogin,
        deadline: Instant,
    ) -> Result<OAuthLogin, SelectError> {
        let id = &rotation.entry.id;
        let lock = timeout_at(deadline, self.store.lock_tokens(id))
            .await
            .or(Err(LoginUnavailable))?;
        let lock = match lock {
            Err(LoginStoreError::Superseded) => return Err(SelectError::UnknownLogin),
            other => store_result(other)?,
        };
        let mut login = OAuthLogin::read(&*self.store, id).await?;
        if let OAuthLogin::Model(observed) = &observed {
            login.matching_model(observed)?;
        }
        if !login.same_settings(&observed) {
            return Err(SelectError::Unavailable);
        }
        let saved = login.tokens().ok_or(LoginUnavailable)?;
        let now = self.clock.now().ok_or(LoginUnavailable)?;
        rotation.state.prune(now);
        if rotation.state.permits(saved, now)
            && (Some(saved) != observed.tokens() || renew_after(saved.expires_at, now))
        {
            return Ok(login);
        }

        let request = login.refresh_request()?;
        let tokens = match self.refresher.refresh(&request, saved).await {
            Ok(tokens) => tokens,
            Err(RefreshError::Refused) => {
                self.report_refusal(id.clone(), LoginRefusal::RefreshRefused);
                return Err(SelectError::Unavailable);
            }
            Err(RefreshError::Unavailable) => return Err(SelectError::Unavailable),
        };
        if !tokens.valid() {
            return Err(SelectError::Unavailable);
        }
        let mut pending = PendingSave {
            lock,
            expected: saved.clone(),
            tokens,
        };
        match pending.save().await {
            Ok(()) => {
                login.replace_tokens(pending.tokens)?;
                let now = self.clock.now().ok_or(LoginUnavailable)?;
                rotation.state.prune(now);
                if login
                    .tokens()
                    .is_none_or(|tokens| !rotation.state.permits(tokens, now))
                {
                    return Err(SelectError::Unavailable);
                }
                Ok(login)
            }
            Err(LoginStoreError::Superseded) => Err(SelectError::Unavailable),
            Err(LoginStoreError::Unavailable) => {
                Warning::RotationSaveFailed.log();
                rotation.set_pending(Some(pending));
                self.start_retry(rotation.entry.clone());
                Err(SelectError::Unavailable)
            }
        }
    }
}

fn renew_after(expiry: Timestamp, now: Timestamp) -> bool {
    expiry.as_millis() - now.as_millis() > REFRESH_EARLY_MS
}
