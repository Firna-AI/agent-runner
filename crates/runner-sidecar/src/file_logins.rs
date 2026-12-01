//! The login records and private files opened at sidecar startup.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use tokio::sync::OwnedMutexGuard;

use crate::logins::{
    GitHubLogin, LoginId, LoginStore, LoginStoreError, ModelCredential, ModelLogin, TokenLock,
    Tokens,
};
use crate::oauth::store::CredentialFile;

pub(crate) struct FileLoginStore {
    records: Arc<RwLock<Records>>,
    files: BTreeMap<LoginId, Arc<CredentialFile>>,
}

struct Records {
    models: BTreeMap<String, ModelLogin>,
    github: BTreeMap<String, GitHubLogin>,
}

impl FileLoginStore {
    pub(crate) fn new(
        models: BTreeMap<String, ModelLogin>,
        github: BTreeMap<String, GitHubLogin>,
        files: BTreeMap<LoginId, Arc<CredentialFile>>,
    ) -> Self {
        Self {
            records: Arc::new(RwLock::new(Records { models, github })),
            files,
        }
    }
}

#[async_trait::async_trait]
impl LoginStore for FileLoginStore {
    async fn model_login(&self, id: &str) -> Result<Option<ModelLogin>, LoginStoreError> {
        let records = self.records.read().or(Err(LoginStoreError))?;
        Ok(records.models.get(id).cloned())
    }

    async fn github_login(&self, id: &str) -> Result<Option<GitHubLogin>, LoginStoreError> {
        let records = self.records.read().or(Err(LoginStoreError))?;
        Ok(records.github.get(id).cloned())
    }

    async fn lock_tokens(&self, id: &LoginId) -> Result<Box<dyn TokenLock>, LoginStoreError> {
        let file = self.files.get(id).ok_or(LoginStoreError)?.clone();
        let rotation = file.lock_tokens().await;
        Ok(Box::new(FileTokenLock {
            id: id.clone(),
            records: self.records.clone(),
            file,
            _rotation: rotation,
        }))
    }

    async fn renewable_logins(&self) -> Result<Vec<LoginId>, LoginStoreError> {
        Ok(self.files.keys().cloned().collect())
    }
}

struct FileTokenLock {
    id: LoginId,
    records: Arc<RwLock<Records>>,
    file: Arc<CredentialFile>,
    _rotation: OwnedMutexGuard<()>,
}

#[async_trait::async_trait]
impl TokenLock for FileTokenLock {
    async fn tokens(&self) -> Result<Tokens, LoginStoreError> {
        let records = self.records.read().or(Err(LoginStoreError))?;
        match &self.id {
            LoginId::Model(id) => {
                let login = records.models.get(id).ok_or(LoginStoreError)?;
                match &login.credential {
                    ModelCredential::OAuth { tokens, .. } => Ok(tokens.clone()),
                    ModelCredential::ApiKey(_) => Err(LoginStoreError),
                }
            }
            LoginId::GitHub(id) => Ok(records
                .github
                .get(id)
                .ok_or(LoginStoreError)?
                .tokens
                .clone()),
        }
    }

    async fn save(&mut self, tokens: &Tokens) -> Result<(), LoginStoreError> {
        self.file.save(tokens).await?;
        let mut records = self.records.write().or(Err(LoginStoreError))?;
        let saved = match &self.id {
            LoginId::Model(id) => {
                let login = records.models.get_mut(id).ok_or(LoginStoreError)?;
                match &mut login.credential {
                    ModelCredential::OAuth { tokens, .. } => tokens,
                    ModelCredential::ApiKey(_) => return Err(LoginStoreError),
                }
            }
            LoginId::GitHub(id) => &mut records.github.get_mut(id).ok_or(LoginStoreError)?.tokens,
        };
        *saved = tokens.clone();
        Ok(())
    }
}
