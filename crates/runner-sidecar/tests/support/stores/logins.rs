//! A shared login store with an independent rotation right for each login.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use runner_sidecar::logins::{
    GitHubLogin, LoginId, LoginRefusal, LoginStore, LoginStoreError, ModelLogin, TokenLock, Tokens,
};
use tokio::sync::{Barrier, Mutex as AsyncMutex, OwnedMutexGuard, oneshot};

use super::LOGIN;
use super::gate::Gate;
use super::records::Records;

type RotationLocks = BTreeMap<LoginId, Arc<AsyncMutex<()>>>;

#[derive(Default)]
pub struct MemoryLogins {
    records: Arc<Mutex<Records>>,
    rotations: Mutex<RotationLocks>,
    rendezvous: Option<Barrier>,
    lock_calls: AtomicUsize,
    save_hooks: Arc<Mutex<SaveHooks>>,
    lock_hook: Mutex<Option<(LoginId, LockWait)>>,
    reports: Mutex<Reports>,
    pub unavailable: AtomicBool,
}

#[derive(Default)]
struct SaveHooks {
    fail: Option<LoginId>,
    gate: Option<(LoginId, Gate)>,
}

#[derive(Default)]
struct Reports {
    calls: Vec<(LoginId, LoginRefusal)>,
    completed: usize,
    gate: Option<Gate>,
}

impl MemoryLogins {
    pub fn rendezvous_on_lock() -> Self {
        Self {
            rendezvous: Some(Barrier::new(2)),
            ..Default::default()
        }
    }

    pub fn insert(&self, login: ModelLogin) {
        self.insert_model(LOGIN, login);
    }

    pub fn insert_model(&self, id: &str, login: ModelLogin) {
        self.records
            .lock()
            .unwrap()
            .models
            .insert(id.to_owned(), login);
    }

    pub fn insert_github(&self, id: &str, login: GitHubLogin) {
        self.records
            .lock()
            .unwrap()
            .github
            .insert(id.to_owned(), login);
    }

    pub fn remove(&self) {
        self.records.lock().unwrap().models.remove(LOGIN);
    }

    pub fn saved_tokens(&self) -> Tokens {
        self.records
            .lock()
            .unwrap()
            .tokens(&LoginId::Model(LOGIN.to_owned()))
            .unwrap()
            .clone()
    }

    pub fn fail_next_save(&self, id: LoginId) {
        self.save_hooks.lock().unwrap().fail = Some(id);
    }

    pub fn hold_next_save(&self, id: LoginId) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (gate, started, release) = Gate::new();
        self.save_hooks.lock().unwrap().gate = Some((id, gate));
        (started, release)
    }

    pub fn hold_next_report(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (gate, started, release) = Gate::new();
        self.reports.lock().unwrap().gate = Some(gate);
        (started, release)
    }

    pub fn assert_refusals(&self, expected: &[(LoginId, LoginRefusal)], case: &str) {
        let reports = self.reports.lock().unwrap();
        assert_eq!(reports.calls.len(), expected.len(), "{case}: report count");
        assert_eq!(
            reports.completed,
            expected.len(),
            "{case}: completed reports"
        );
        for ((actual_id, actual_refusal), (id, refusal)) in reports.calls.iter().zip(expected) {
            assert!(actual_id == id, "{case}: report login ID");
            assert_eq!(actual_refusal, refusal, "{case}: refusal reason");
        }
    }

    pub fn lock_calls(&self) -> usize {
        self.lock_calls.load(Ordering::Relaxed)
    }

    pub fn notify_next_lock(&self, id: LoginId) -> (oneshot::Receiver<()>, oneshot::Receiver<()>) {
        let (signal, entered) = oneshot::channel();
        let (ended, finished) = oneshot::channel();
        *self.lock_hook.lock().unwrap() = Some((
            id,
            LockWait {
                signal,
                ended: OnLockEnd(Some(ended)),
            },
        ));
        (entered, finished)
    }
}

#[async_trait::async_trait]
impl LoginStore for MemoryLogins {
    async fn model_login(&self, id: &str) -> Result<Option<ModelLogin>, LoginStoreError> {
        if self.unavailable.load(Ordering::Relaxed) {
            return Err(LoginStoreError::Unavailable);
        }
        Ok(self.records.lock().unwrap().models.get(id).cloned())
    }

    async fn github_login(&self, id: &str) -> Result<Option<GitHubLogin>, LoginStoreError> {
        Ok(self.records.lock().unwrap().github.get(id).cloned())
    }

    async fn lock_tokens(&self, id: &LoginId) -> Result<Box<dyn TokenLock>, LoginStoreError> {
        let previous_calls = self.lock_calls.fetch_add(1, Ordering::Relaxed);
        if let Some(rendezvous) = &self.rendezvous
            && previous_calls < 2
        {
            rendezvous.wait().await;
        }
        let rotation = self
            .rotations
            .lock()
            .unwrap()
            .entry(id.clone())
            .or_default()
            .clone();
        let _lock_wait = {
            let mut hook = self.lock_hook.lock().unwrap();
            if hook.as_ref().is_some_and(|(held, _)| held == id) {
                let (_, LockWait { signal, ended }) = hook.take().unwrap();
                let _ = signal.send(());
                Some(ended)
            } else {
                None
            }
        };
        Ok(Box::new(MemoryLock {
            records: self.records.clone(),
            save_hooks: self.save_hooks.clone(),
            id: id.clone(),
            _rotation: rotation.lock_owned().await,
        }))
    }

    async fn login_refused(
        &self,
        id: &LoginId,
        refusal: LoginRefusal,
    ) -> Result<(), LoginStoreError> {
        let gate = {
            let mut reports = self.reports.lock().unwrap();
            reports.calls.push((id.clone(), refusal));
            reports.gate.take()
        };
        if let Some(gate) = gate {
            gate.wait().await.or(Err(LoginStoreError::Unavailable))?;
        }
        self.reports.lock().unwrap().completed += 1;
        Ok(())
    }
}

struct LockWait {
    signal: oneshot::Sender<()>,
    ended: OnLockEnd,
}

struct OnLockEnd(Option<oneshot::Sender<()>>);

impl Drop for OnLockEnd {
    fn drop(&mut self) {
        if let Some(ended) = self.0.take() {
            let _ = ended.send(());
        }
    }
}

struct MemoryLock {
    records: Arc<Mutex<Records>>,
    save_hooks: Arc<Mutex<SaveHooks>>,
    id: LoginId,
    _rotation: OwnedMutexGuard<()>,
}

#[async_trait::async_trait]
impl TokenLock for MemoryLock {
    async fn save(&mut self, expected: &Tokens, new: &Tokens) -> Result<(), LoginStoreError> {
        let gate = {
            let mut hooks = self.save_hooks.lock().unwrap();
            if hooks.fail.as_ref() == Some(&self.id) {
                hooks.fail = None;
                return Err(LoginStoreError::Unavailable);
            }
            if hooks.gate.as_ref().is_some_and(|(id, _)| id == &self.id) {
                hooks.gate.take().map(|(_, gate)| gate)
            } else {
                None
            }
        };
        if let Some(gate) = gate {
            gate.wait().await.or(Err(LoginStoreError::Unavailable))?;
        }
        self.records.lock().unwrap().save(&self.id, expected, new)
    }
}
