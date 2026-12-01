//! Validate login records and resolve the settings sent to providers.

use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use url::Url;

use crate::endpoint::{check_endpoint, resolve_endpoint};
use crate::error::Error;
use crate::logins::{
    GitHubLogin, LoginId, LoginStore, LoginStoreError, ModelCredential, ModelLogin, Tokens,
};
use crate::oauth::LoginUnavailable;
use crate::oauth::provider::RefreshRequest;

const ANTHROPIC: &str = "https://api.anthropic.com";
const OPENAI: &str = "https://api.openai.com/v1";
const CHATGPT: &str = "https://chatgpt.com";

pub(crate) enum LoginRecord<'a> {
    Model(&'a ModelLogin),
    GitHub(&'a GitHubLogin),
}

pub(crate) fn check_login(record: LoginRecord<'_>) -> Result<(), Error> {
    match record {
        LoginRecord::Model(login) => {
            if let Some(upstream) = &login.upstream {
                check_endpoint(upstream)?;
            }
            match &login.credential {
                ModelCredential::ApiKey(key) if valid_secret(key) => Ok(()),
                ModelCredential::ApiKey(_) => Err(Error::Settings),
                ModelCredential::OAuth {
                    tokens,
                    account_id,
                    refresh_url,
                    client_id,
                } => {
                    match (login.agent, account_id) {
                        (Agent::Codex, Some(account)) if visible(account) => {}
                        (Agent::Claude, None) => {}
                        _ => return Err(Error::Settings),
                    }
                    check_oauth(tokens, client_id.as_deref(), refresh_url.as_ref())
                }
            }
        }
        LoginRecord::GitHub(login) => {
            if !valid_secret(&login.client_secret) {
                return Err(Error::Settings);
            }
            check_oauth(
                &login.tokens,
                Some(&login.client_id),
                login.refresh_url.as_ref(),
            )
        }
    }
}

fn check_oauth(
    tokens: &Tokens,
    client_id: Option<&str>,
    refresh_url: Option<&Url>,
) -> Result<(), Error> {
    if client_id.is_some_and(str::is_empty) || !tokens.valid() {
        return Err(Error::Settings);
    }
    if let Some(url) = refresh_url {
        check_endpoint(url)?;
    }
    Ok(())
}

pub(crate) fn valid_secret(secret: &SensitiveString) -> bool {
    visible(secret.expose())
}

fn visible(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_graphic())
}

impl Tokens {
    pub(crate) fn valid(&self) -> bool {
        valid_secret(&self.access_token) && valid_secret(&self.refresh_token)
    }
}

pub(crate) async fn read_model(
    store: &dyn LoginStore,
    id: &str,
) -> Result<Option<ModelLogin>, LoginUnavailable> {
    let login = store_result(store.model_login(id).await)?;
    if let Some(login) = &login {
        check_stored_login(LoginRecord::Model(login))?;
    }
    Ok(login)
}

pub(crate) async fn read_github(
    store: &dyn LoginStore,
    id: &str,
) -> Result<Option<GitHubLogin>, LoginUnavailable> {
    let login = store_result(store.github_login(id).await)?;
    if let Some(login) = &login {
        check_stored_login(LoginRecord::GitHub(login))?;
    }
    Ok(login)
}

fn check_stored_login(record: LoginRecord<'_>) -> Result<(), LoginUnavailable> {
    check_login(record)
        .inspect_err(|_| tracing::warn!("Login store returned an invalid record"))
        .or(Err(LoginUnavailable))
}

pub(crate) fn store_result<T>(result: Result<T, LoginStoreError>) -> Result<T, LoginUnavailable> {
    result
        .inspect_err(|_| tracing::warn!("Login store operation failed"))
        .or(Err(LoginUnavailable))
}

pub(crate) enum Credential<'a> {
    ApiKey(&'a SensitiveString),
    OAuth(RefreshRequest, &'a Tokens),
}

impl ModelLogin {
    pub(crate) fn kind(&self) -> LoginKind {
        match self.credential {
            ModelCredential::ApiKey(_) => LoginKind::ApiKey,
            ModelCredential::OAuth { .. } => LoginKind::Token,
        }
    }

    pub(crate) fn endpoint(&self) -> Result<Url, Error> {
        resolve_endpoint(
            self.upstream.as_ref(),
            match (self.agent, self.kind()) {
                (Agent::Claude, _) => ANTHROPIC,
                (Agent::Codex, LoginKind::ApiKey) => OPENAI,
                (Agent::Codex, LoginKind::Token) => CHATGPT,
            },
        )
    }

    pub(crate) fn account_id(&self) -> Option<&str> {
        match &self.credential {
            ModelCredential::OAuth { account_id, .. } => account_id.as_deref(),
            ModelCredential::ApiKey(_) => None,
        }
    }

    pub(crate) fn credential(&self) -> Result<Credential<'_>, Error> {
        Ok(match &self.credential {
            ModelCredential::ApiKey(key) => Credential::ApiKey(key),
            ModelCredential::OAuth {
                tokens,
                refresh_url,
                client_id,
                ..
            } => Credential::OAuth(
                RefreshRequest::model(self.agent, refresh_url.as_ref(), client_id.as_deref())?,
                tokens,
            ),
        })
    }
}

pub(crate) enum Access<'a> {
    Key(&'a SensitiveString),
    OAuth {
        id: LoginId,
        request: &'a RefreshRequest,
        tokens: Tokens,
    },
}

impl Access<'_> {
    pub(crate) fn value(&self) -> &str {
        match self {
            Self::Key(key) => key.expose(),
            Self::OAuth { tokens, .. } => tokens.access_token.expose(),
        }
    }

    pub(crate) fn refresh_value(&self) -> Option<&str> {
        match self {
            Self::Key(_) => None,
            Self::OAuth { tokens, .. } => Some(tokens.refresh_token.expose()),
        }
    }
}

#[cfg(test)]
#[path = "_tests_/login_record_tests.rs"]
mod login_record_tests;
