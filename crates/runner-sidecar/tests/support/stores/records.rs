//! Namespaced records and the fenced token update.

use std::collections::BTreeMap;

use runner_sidecar::logins::{
    GitHubLogin, LoginId, LoginStoreError, ModelCredential, ModelLogin, Tokens,
};

#[derive(Default)]
pub(super) struct Records {
    pub(super) models: BTreeMap<String, ModelLogin>,
    pub(super) github: BTreeMap<String, GitHubLogin>,
}

impl Records {
    pub(super) fn tokens(&self, id: &LoginId) -> Result<&Tokens, LoginStoreError> {
        let tokens = match id {
            LoginId::Model(id) => self
                .models
                .get(id)
                .and_then(|login| match &login.credential {
                    ModelCredential::OAuth { tokens, .. } => Some(tokens),
                    ModelCredential::ApiKey(_) | ModelCredential::FixedToken(_) => None,
                }),
            LoginId::GitHub(id) => self.github.get(id).map(|login| &login.tokens),
        };
        tokens.ok_or(LoginStoreError::Superseded)
    }

    pub(super) fn save(
        &mut self,
        id: &LoginId,
        expected: &Tokens,
        rotated: &Tokens,
    ) -> Result<(), LoginStoreError> {
        if self.tokens(id)? != expected {
            return Err(LoginStoreError::Superseded);
        }
        match id {
            LoginId::Model(id) => {
                let login = self.models.get_mut(id).unwrap();
                let ModelCredential::OAuth { tokens, .. } = &mut login.credential else {
                    panic!("expected an OAuth login");
                };
                *tokens = rotated.clone();
            }
            LoginId::GitHub(id) => self.github.get_mut(id).unwrap().tokens = rotated.clone(),
        }
        Ok(())
    }
}
