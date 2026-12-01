//! In-memory stores for gateways running in the same loopback test.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use reqwest::Url;
use runner_protocol::credentials::LoginKind;
use runner_protocol::ids::TurnId;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use runner_sidecar::logins::{
    GitHubLogin, LoginId, LoginStore, LoginStoreError, ModelCredential, ModelLogin, TokenLock,
    Tokens,
};
use runner_sidecar::revocation::{RevocationStore, RevocationStoreError, VerifiedToken};
use runner_sidecar::token::{Claims, sign};
use runner_sidecar::{Gateway, GatewaySettings};
use tokio::sync::{Barrier, Mutex as AsyncMutex, OwnedMutexGuard};

use super::{FUTURE, OPENAI_KEY, Server, signing_key};

pub const LOGIN: &str = "fixture-login";
const KID: &str = "fixture";

type Models = Arc<Mutex<BTreeMap<String, ModelLogin>>>;

#[derive(Default)]
pub struct MemoryLogins {
    models: Models,
    rotation: Arc<AsyncMutex<()>>,
    reads: Option<Barrier>,
    pub unavailable: AtomicBool,
}

impl MemoryLogins {
    pub fn rendezvous_on_read() -> Self {
        Self {
            reads: Some(Barrier::new(2)),
            ..Default::default()
        }
    }

    pub fn insert(&self, login: ModelLogin) {
        self.models.lock().unwrap().insert(LOGIN.to_owned(), login);
    }

    pub fn remove(&self) {
        self.models.lock().unwrap().remove(LOGIN);
    }

    pub fn saved_tokens(&self) -> Tokens {
        let records = self.models.lock().unwrap();
        match &records[LOGIN].credential {
            ModelCredential::OAuth { tokens, .. } => tokens.clone(),
            ModelCredential::ApiKey(_) => panic!("expected an OAuth login"),
        }
    }
}

#[async_trait::async_trait]
impl LoginStore for MemoryLogins {
    async fn model_login(&self, id: &str) -> Result<Option<ModelLogin>, LoginStoreError> {
        if self.unavailable.load(Ordering::Relaxed) {
            return Err(LoginStoreError);
        }
        let record = self.models.lock().unwrap().get(id).cloned();
        if let Some(reads) = &self.reads {
            reads.wait().await;
        }
        Ok(record)
    }

    async fn github_login(&self, _id: &str) -> Result<Option<GitHubLogin>, LoginStoreError> {
        Ok(None)
    }

    async fn lock_tokens(&self, id: &LoginId) -> Result<Box<dyn TokenLock>, LoginStoreError> {
        let LoginId::Model(id) = id else {
            return Err(LoginStoreError);
        };
        let rotation = self.rotation.clone().lock_owned().await;
        Ok(Box::new(MemoryLock {
            models: self.models.clone(),
            id: id.clone(),
            _rotation: rotation,
        }))
    }
}

struct MemoryLock {
    models: Models,
    id: String,
    _rotation: OwnedMutexGuard<()>,
}

#[async_trait::async_trait]
impl TokenLock for MemoryLock {
    async fn tokens(&self) -> Result<Tokens, LoginStoreError> {
        let models = self.models.lock().unwrap();
        match &models.get(&self.id).ok_or(LoginStoreError)?.credential {
            ModelCredential::OAuth { tokens, .. } => Ok(tokens.clone()),
            ModelCredential::ApiKey(_) => Err(LoginStoreError),
        }
    }

    async fn save(&mut self, new: &Tokens) -> Result<(), LoginStoreError> {
        let mut models = self.models.lock().unwrap();
        let record = models.get_mut(&self.id).ok_or(LoginStoreError)?;
        let ModelCredential::OAuth { tokens, .. } = &mut record.credential else {
            return Err(LoginStoreError);
        };
        *tokens = new.clone();
        Ok(())
    }
}

#[derive(Default)]
pub struct MemoryRevocations {
    revoked: Mutex<BTreeSet<String>>,
    ended: Mutex<BTreeSet<TurnId>>,
    pub unavailable: AtomicBool,
}

impl MemoryRevocations {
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
        self.revoked
            .lock()
            .unwrap()
            .insert(token.digest().to_owned());
        Ok(())
    }
}

pub fn embedded(logins: Arc<MemoryLogins>, revocations: Arc<MemoryRevocations>) -> Gateway {
    Gateway::new(GatewaySettings {
        keys: BTreeMap::from([(KID.to_owned(), signing_key().verifying_key())]),
        logins,
        revocations,
    })
    .unwrap()
}

pub fn api_login(upstream: &Server) -> ModelLogin {
    ModelLogin {
        agent: Agent::Codex,
        upstream: Some(Url::parse(&upstream.url()).unwrap()),
        credential: ModelCredential::ApiKey(SensitiveString::new(OPENAI_KEY)),
    }
}

pub fn oauth_login(upstream: &Server, expires_at: i64) -> ModelLogin {
    let base = Url::parse(&upstream.url()).unwrap();
    ModelLogin {
        agent: Agent::Claude,
        upstream: Some(base.clone()),
        credential: ModelCredential::OAuth {
            tokens: Tokens {
                access_token: SensitiveString::new("old-access"),
                refresh_token: SensitiveString::new("old-refresh"),
                expires_at: Timestamp::from_millis(expires_at).unwrap(),
            },
            account_id: None,
            refresh_url: Some(base.join("refresh").unwrap()),
            client_id: Some("test-client".to_owned()),
        },
    }
}

pub fn turn(agent: Agent, kind: LoginKind, turn: &str) -> SensitiveString {
    sign(
        &Claims {
            kid: KID.to_owned(),
            agent,
            login_id: LOGIN.to_owned(),
            turn_id: TurnId::new(turn).unwrap(),
            exp: Timestamp::from_millis(FUTURE).unwrap(),
            github_login_id: None,
        },
        kind,
        &signing_key(),
    )
    .unwrap()
}

pub fn codex_request(
    client: &reqwest::Client,
    sidecar: &Server,
    turn: &SensitiveString,
) -> reqwest::RequestBuilder {
    client
        .post(format!("{}/v1/model/codex/responses", sidecar.url()))
        .bearer_auth(turn.expose())
        .body("{}")
}
