//! Keep live turn credentials in memory until their terminal transition.

use std::collections::BTreeMap;
use std::time::Duration;

use runner_protocol::credentials::{GatewayCredential, TurnCredential};
use runner_protocol::ids::{ThreadId, TurnId};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turn_events::TurnContext;
use tokio::sync::Mutex;

use crate::revocation::Unavailable;
use crate::state::State;

use super::Shared;

pub(super) type Bearer<'a> = (&'a str, &'a SensitiveString);

pub(super) fn bearer(credential: &TurnCredential) -> Option<Bearer<'_>> {
    credential.gateway().map(gateway_bearer)
}

fn gateway_bearer(credential: &GatewayCredential) -> Bearer<'_> {
    (&credential.gateway_url, &credential.token)
}

#[derive(Default)]
pub(super) struct TurnCredentials(Mutex<BTreeMap<(ThreadId, TurnId), GatewayCredential>>);

impl Shared {
    pub(super) async fn remember_credential(
        &self,
        turn: &TurnContext,
        credential: &TurnCredential,
    ) {
        if self.services.turn_revoker.is_some()
            && let Some(credential) = credential.gateway()
        {
            self.turn_credentials.0.lock().await.insert(
                (turn.thread_id.clone(), turn.turn_id.clone()),
                credential.clone(),
            );
        }
    }

    pub(super) async fn revoke_turn(&self, turn: &TurnContext) {
        let credential = self
            .turn_credentials
            .0
            .lock()
            .await
            .remove(&(turn.thread_id.clone(), turn.turn_id.clone()));
        if let Some(credential) = credential.as_ref() {
            self.revoke_bearer(gateway_bearer(credential)).await;
        }
    }

    pub(super) async fn revoke_recovered_turns(&self) {
        if self.services.turn_revoker.is_some() {
            for turn in self.journal.inspect(State::open_turns).await {
                self.revoke_turn(&turn).await;
            }
        }
    }

    pub(super) async fn revoke_refused_turn(
        &self,
        turn: &TurnContext,
        credential: Option<Bearer<'_>>,
    ) {
        if let Some(credential) = credential
            && self.services.turn_revoker.is_some()
            && self
                .journal
                .inspect(|state| state.turn(turn).is_none())
                .await
        {
            self.revoke_bearer(credential).await;
        }
    }

    async fn revoke_bearer(&self, (gateway, token): Bearer<'_>) {
        let Some(revoker) = &self.services.turn_revoker else {
            return;
        };
        let result = tokio::select! {
            result = revoker.revoke(gateway, token) => result,
            _ = self.services.clock.sleep(Duration::from_secs(2)) => Err(Unavailable),
        };
        if result.is_err() {
            tracing::warn!("[runner-core] could not revoke the turn token");
        }
    }
}
