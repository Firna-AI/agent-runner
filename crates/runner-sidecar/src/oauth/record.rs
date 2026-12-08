//! Keep the provider settings and tokens of a selected login together.

use crate::error::LoginUnavailable;
use crate::login_record::{read_github, read_model};
use crate::logins::{GitHubLogin, LoginId, LoginStore, ModelCredential, ModelLogin, Tokens};

use super::provider::RefreshRequest;
use super::rotation::SelectError;

pub(super) enum OAuthLogin {
    Model(ModelLogin),
    GitHub(GitHubLogin),
}

impl OAuthLogin {
    pub(super) async fn read(store: &dyn LoginStore, id: &LoginId) -> Result<Self, SelectError> {
        match id {
            LoginId::Model(id) => Ok(Self::Model(
                read_model(store, id)
                    .await?
                    .ok_or(SelectError::UnknownLogin)?,
            )),
            LoginId::GitHub(id) => Ok(Self::GitHub(
                read_github(store, id)
                    .await?
                    .ok_or(SelectError::UnknownLogin)?,
            )),
        }
    }

    pub(super) fn tokens(&self) -> Option<&Tokens> {
        match self {
            Self::Model(login) => login.oauth_tokens(),
            Self::GitHub(login) => Some(&login.tokens),
        }
    }

    pub(super) fn matching_model(&self, observed: &ModelLogin) -> Result<&ModelLogin, SelectError> {
        let Self::Model(login) = self else {
            return Err(SelectError::Unavailable);
        };
        if login.agent != observed.agent || login.kind() != observed.kind() {
            return Err(SelectError::ChangedKind);
        }
        Ok(login)
    }

    pub(super) fn same_settings(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Model(left), Self::Model(right)) => left.same_oauth_settings(right),
            (Self::GitHub(left), Self::GitHub(right)) => {
                left.client_id == right.client_id
                    && left.client_secret == right.client_secret
                    && left.refresh_url == right.refresh_url
            }
            _ => false,
        }
    }

    pub(super) fn refresh_request(&self) -> Result<RefreshRequest, LoginUnavailable> {
        match self {
            Self::Model(login) => login.refresh_request(),
            Self::GitHub(login) => RefreshRequest::github(login).or(Err(LoginUnavailable)),
        }
    }

    pub(super) fn replace_tokens(&mut self, tokens: Tokens) -> Result<(), LoginUnavailable> {
        match self {
            Self::Model(ModelLogin {
                credential: ModelCredential::OAuth { tokens: stored, .. },
                ..
            }) => *stored = tokens,
            Self::GitHub(login) => login.tokens = tokens,
            Self::Model(_) => return Err(LoginUnavailable),
        }
        Ok(())
    }
}
