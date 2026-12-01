//! In-memory revocation records with a controllable write.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_protocol::ids::TurnId;
use runner_sidecar::revocation::{RevocationStore, RevocationStoreError, VerifiedToken};
use tokio::sync::oneshot;

use super::gate::Gate;

#[derive(Default)]
pub struct MemoryRevocations {
    revoked: Mutex<BTreeSet<String>>,
    ended: Mutex<BTreeSet<TurnId>>,
    gate: Mutex<Option<Gate>>,
    pub unavailable: AtomicBool,
}

impl MemoryRevocations {
    pub fn hold_next_revoke(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (gate, started, release) = Gate::new();
        *self.gate.lock().unwrap() = Some(gate);
        (started, release)
    }

    pub fn end(&self, turn: &str) {
        self.ended
            .lock()
            .unwrap()
            .insert(TurnId::new(turn).unwrap());
    }
}

#[async_trait::async_trait]
impl RevocationStore for MemoryRevocations {
    async fn permits(&self, token: &VerifiedToken) -> Result<bool, RevocationStoreError> {
        if self.unavailable.load(Ordering::Relaxed) {
            return Err(RevocationStoreError);
        }
        Ok(!self.revoked.lock().unwrap().contains(token.digest())
            && !self.ended.lock().unwrap().contains(&token.claims().turn_id))
    }

    async fn revoke(&self, token: &VerifiedToken) -> Result<(), RevocationStoreError> {
        if self.unavailable.load(Ordering::Relaxed) {
            return Err(RevocationStoreError);
        }
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.wait().await.or(Err(RevocationStoreError))?;
        }
        self.revoked
            .lock()
            .unwrap()
            .insert(token.digest().to_owned());
        Ok(())
    }
}
