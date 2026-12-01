//! Retry a failed OAuth save while retaining the store rotation right.

use std::sync::Arc;
use std::time::Duration;

use crate::logins::{LoginId, LoginStoreError};

use super::OAuth;
use super::rotation_state::RotationEntry;

const FIRST_DELAY: Duration = Duration::from_secs(1);
const MAX_DELAY: Duration = Duration::from_secs(30);

impl OAuth {
    pub(super) fn start_retry(self: &Arc<Self>, entry: RotationEntry) {
        let oauth = self.clone();
        self.jobs
            .tracker
            .spawn(async move { oauth.retry(entry).await });
    }

    async fn retry(&self, entry: RotationEntry) {
        let mut delay = FIRST_DELAY;
        loop {
            tokio::select! {
                () = self.jobs.stopping.cancelled() => {}
                () = tokio::time::sleep(delay) => {}
            }
            let mut rotation = entry.clone().lock().await;
            let final_attempt = self.jobs.stopping.is_cancelled();
            let Some(pending) = rotation.state.pending.as_mut() else {
                return;
            };
            let result = if self.login_removed(&entry.id).await {
                Err(LoginStoreError::Superseded)
            } else {
                pending.save().await
            };
            match result {
                Ok(()) => {
                    rotation.set_pending(None);
                    rotation.state.clear_rejections();
                    return;
                }
                Err(LoginStoreError::Superseded) => {
                    if final_attempt {
                        tracing::warn!("Discarded rotated OAuth credentials before shutdown");
                    }
                    rotation.set_pending(None);
                    return;
                }
                Err(LoginStoreError::Unavailable) if final_attempt => {
                    tracing::warn!("Could not save rotated OAuth credentials before shutdown");
                    rotation.set_pending(None);
                    return;
                }
                Err(LoginStoreError::Unavailable) => {
                    delay = (delay * 2).min(MAX_DELAY);
                }
            }
        }
    }

    async fn login_removed(&self, id: &LoginId) -> bool {
        match id {
            LoginId::Model(id) => matches!(
                self.store.model_login(id).await,
                Ok(None) | Err(LoginStoreError::Superseded)
            ),
            LoginId::GitHub(id) => matches!(
                self.store.github_login(id).await,
                Ok(None) | Err(LoginStoreError::Superseded)
            ),
        }
    }
}
