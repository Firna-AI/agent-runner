//! Renew the OAuth logins named by the store while the gateway is idle.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;

use crate::login_record::store_result;
use crate::warning::Warning;

use super::OAuth;

impl OAuth {
    pub(crate) async fn renew(self: &Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if let Some(now) = self.clock.now() {
                self.rotations.prune(now);
            }
            let Ok(ids) = store_result(self.store.renewable_logins().await) else {
                continue;
            };
            join_all(ids.into_iter().map(|id| async {
                if self.select(id, None, false).await.is_err() {
                    Warning::LoginRefreshFailed.log();
                }
            }))
            .await;
        }
    }
}
