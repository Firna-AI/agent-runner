//! The login records and private files opened at sidecar startup.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use tokio::sync::OwnedMutexGuard;

use crate::logins::{
    GitHubLogin, LoginId, LoginRefusal, LoginStore, LoginStoreError, ModelCredential, ModelLogin,
    TokenLock, Tokens,
};
use crate::oauth::store::CredentialFile;
use crate::warning::Warning;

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
        let records = self.records.read().or(Err(LoginStoreError::Unavailable))?;
        Ok(records.models.get(id).cloned())
    }

    async fn github_login(&self, id: &str) -> Result<Option<GitHubLogin>, LoginStoreError> {
        let records = self.records.read().or(Err(LoginStoreError::Unavailable))?;
        Ok(records.github.get(id).cloned())
    }

    async fn lock_tokens(&self, id: &LoginId) -> Result<Box<dyn TokenLock>, LoginStoreError> {
        let file = self
            .files
            .get(id)
            .ok_or(LoginStoreError::Superseded)?
            .clone();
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

    async fn login_refused(
        &self,
        _id: &LoginId,
        _refusal: LoginRefusal,
    ) -> Result<(), LoginStoreError> {
        Warning::LoginRefused.log();
        Ok(())
    }
}

struct FileTokenLock {
    id: LoginId,
    records: Arc<RwLock<Records>>,
    file: Arc<CredentialFile>,
    _rotation: OwnedMutexGuard<()>,
}

impl Records {
    fn tokens_mut(&mut self, id: &LoginId) -> Option<&mut Tokens> {
        match id {
            LoginId::Model(id) => match &mut self.models.get_mut(id)?.credential {
                ModelCredential::OAuth { tokens, .. } => Some(tokens),
                ModelCredential::ApiKey(_) | ModelCredential::FixedToken(_) => None,
            },
            LoginId::GitHub(id) => Some(&mut self.github.get_mut(id)?.tokens),
        }
    }

    fn tokens(&self, id: &LoginId) -> Option<&Tokens> {
        match id {
            LoginId::Model(id) => self.models.get(id)?.oauth_tokens(),
            LoginId::GitHub(id) => Some(&self.github.get(id)?.tokens),
        }
    }
}

#[async_trait::async_trait]
impl TokenLock for FileTokenLock {
    async fn save(&mut self, expected: &Tokens, tokens: &Tokens) -> Result<(), LoginStoreError> {
        {
            let records = self.records.read().or(Err(LoginStoreError::Unavailable))?;
            if records.tokens(&self.id) != Some(expected) {
                return Err(LoginStoreError::Superseded);
            }
        }
        // Only this lock can change the record. Readers may access it during disk I/O.
        self.file.save(tokens).await?;
        let mut records = self.records.write().or(Err(LoginStoreError::Unavailable))?;
        let saved = records
            .tokens_mut(&self.id)
            .ok_or(LoginStoreError::Superseded)?;
        *saved = tokens.clone();
        Ok(())
    }
}

#[cfg(test)]
#[path = "_tests_/file_login_tests.rs"]
mod file_login_tests;
