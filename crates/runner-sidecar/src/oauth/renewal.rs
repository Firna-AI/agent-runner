//! Renew the OAuth logins named by the store while the gateway is idle.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;

use crate::login_record::{Credential, read_github, read_model, store_result};
use crate::logins::LoginId;

use super::provider::RefreshRequest;
use super::{LoginUnavailable, OAuth};

impl OAuth {
    pub(crate) async fn renew(self: &Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let Ok(ids) = store_result(self.store.renewable_logins().await) else {
                continue;
            };
            join_all(ids.iter().map(|id| async {
                if self.renew_login(id).await.is_err() {
                    tracing::warn!("Could not refresh a login");
                }
            }))
            .await;
        }
    }

    async fn renew_login(self: &Arc<Self>, id: &LoginId) -> Result<(), LoginUnavailable> {
        match id {
            LoginId::Model(name) => {
                if let Some(login) = read_model(&*self.store, name).await?
                    && let Credential::OAuth(spec, tokens) =
                        login.credential().or(Err(LoginUnavailable))?
                {
                    self.current(id, &spec, tokens).await?;
                }
            }
            LoginId::GitHub(name) => {
                if let Some(login) = read_github(&*self.store, name).await? {
                    let spec = RefreshRequest::github(&login).or(Err(LoginUnavailable))?;
                    self.current(id, &spec, &login.tokens).await?;
                }
            }
        }
        Ok(())
    }
}
