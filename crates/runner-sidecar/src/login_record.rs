//! Validate login records and resolve the settings sent to providers.

use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use url::Url;

use crate::endpoint::{check_endpoint, resolve_endpoint};
use crate::error::Error;
use crate::logins::{
    GitHubLogin, LoginStore, LoginStoreError, ModelCredential, ModelLogin, Tokens,
};
use crate::oauth::LoginUnavailable;
use crate::oauth::provider::RefreshRequest;
use crate::warning::Warning;

const ANTHROPIC: &str = "https://api.anthropic.com";
const OPENAI: &str = "https://api.openai.com/v1";
const CHATGPT: &str = "https://chatgpt.com";

pub(crate) enum LoginRecord<'a> {
    Model(&'a ModelLogin),
    GitHub(&'a GitHubLogin),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum InvalidLogin {
    #[error("[runner-sidecar/logins] invalid login metadata")]
    Metadata,
    #[error("[runner-sidecar/logins] invalid OAuth token values")]
    Tokens,
}

impl From<InvalidLogin> for Error {
    fn from(error: InvalidLogin) -> Self {
        match error {
            InvalidLogin::Metadata => Self::Settings,
            InvalidLogin::Tokens => Self::Store,
        }
    }
}

pub(crate) fn check_login(record: LoginRecord<'_>) -> Result<(), InvalidLogin> {
    match record {
        LoginRecord::Model(login) => {
            if let Some(upstream) = &login.upstream {
                check_endpoint(upstream).or(Err(InvalidLogin::Metadata))?;
            }
            match &login.credential {
                ModelCredential::ApiKey(key) => check_api_key(key),
                ModelCredential::FixedToken(token) => check_fixed_token(login.agent, token),
                ModelCredential::OAuth {
                    tokens,
                    account_id,
                    refresh_url,
                    client_id,
                } => {
                    check_model_oauth_settings(
                        login.agent,
                        account_id.as_deref(),
                        client_id.as_deref(),
                        refresh_url.as_ref(),
                    )?;
                    check_tokens(tokens)
                }
            }
        }
        LoginRecord::GitHub(login) => {
            check_github_oauth_settings(
                &login.client_id,
                &login.client_secret,
                login.refresh_url.as_ref(),
            )?;
            check_tokens(&login.tokens)
        }
    }
}

pub(crate) fn check_api_key(key: &SensitiveString) -> Result<(), InvalidLogin> {
    valid_secret(key)
        .then_some(())
        .ok_or(InvalidLogin::Metadata)
}

pub(crate) fn check_fixed_token(agent: Agent, token: &SensitiveString) -> Result<(), InvalidLogin> {
    (agent == Agent::Claude && valid_secret(token))
        .then_some(())
        .ok_or(InvalidLogin::Metadata)
}

pub(crate) fn check_model_oauth_settings(
    agent: Agent,
    account_id: Option<&str>,
    client_id: Option<&str>,
    refresh_url: Option<&Url>,
) -> Result<(), InvalidLogin> {
    match (agent, account_id) {
        (Agent::Codex, Some(account)) if visible(account) => {}
        (Agent::Claude, None) => {}
        _ => return Err(InvalidLogin::Metadata),
    }
    check_oauth_settings(client_id, refresh_url)
}

pub(crate) fn check_github_oauth_settings(
    client_id: &str,
    client_secret: &SensitiveString,
    refresh_url: Option<&Url>,
) -> Result<(), InvalidLogin> {
    if !valid_secret(client_secret) {
        return Err(InvalidLogin::Metadata);
    }
    check_oauth_settings(Some(client_id), refresh_url)
}

fn check_oauth_settings(
    client_id: Option<&str>,
    refresh_url: Option<&Url>,
) -> Result<(), InvalidLogin> {
    if client_id.is_some_and(str::is_empty) {
        return Err(InvalidLogin::Metadata);
    }
    if let Some(url) = refresh_url {
        check_endpoint(url).or(Err(InvalidLogin::Metadata))?;
    }
    Ok(())
}

pub(crate) fn check_tokens(tokens: &Tokens) -> Result<(), InvalidLogin> {
    tokens.valid().then_some(()).ok_or(InvalidLogin::Tokens)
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
        .inspect_err(|_| Warning::InvalidLoginRecord.log())
        .or(Err(LoginUnavailable))
}

pub(crate) fn store_result<T>(result: Result<T, LoginStoreError>) -> Result<T, LoginUnavailable> {
    result
        .inspect_err(|_| Warning::LoginStoreFailed.log())
        .or(Err(LoginUnavailable))
}

impl ModelLogin {
    pub(crate) fn kind(&self) -> LoginKind {
        match self.credential {
            ModelCredential::ApiKey(_) => LoginKind::ApiKey,
            ModelCredential::FixedToken(_) | ModelCredential::OAuth { .. } => LoginKind::Token,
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
            ModelCredential::ApiKey(_) | ModelCredential::FixedToken(_) => None,
        }
    }

    pub(crate) fn oauth_tokens(&self) -> Option<&Tokens> {
        match &self.credential {
            ModelCredential::ApiKey(_) | ModelCredential::FixedToken(_) => None,
            ModelCredential::OAuth { tokens, .. } => Some(tokens),
        }
    }

    pub(crate) fn access_value(&self) -> &str {
        match &self.credential {
            ModelCredential::ApiKey(secret) | ModelCredential::FixedToken(secret) => {
                secret.expose()
            }
            ModelCredential::OAuth { tokens, .. } => tokens.access_token.expose(),
        }
    }

    pub(crate) fn refresh_request(&self) -> Result<RefreshRequest, LoginUnavailable> {
        match &self.credential {
            ModelCredential::OAuth {
                refresh_url,
                client_id,
                ..
            } => RefreshRequest::model(self.agent, refresh_url.as_ref(), client_id.as_deref())
                .or(Err(LoginUnavailable)),
            ModelCredential::ApiKey(_) | ModelCredential::FixedToken(_) => Err(LoginUnavailable),
        }
    }

    pub(crate) fn same_oauth_settings(&self, other: &Self) -> bool {
        let ModelCredential::OAuth {
            account_id,
            refresh_url,
            client_id,
            ..
        } = &self.credential
        else {
            return false;
        };
        self.agent == other.agent
            && self.upstream == other.upstream
            && matches!(&other.credential, ModelCredential::OAuth {
                account_id: other_account,
                refresh_url: other_url,
                client_id: other_client,
                ..
            } if account_id == other_account && refresh_url == other_url && client_id == other_client)
    }
}

#[cfg(test)]
#[path = "_tests_/login_record_tests.rs"]
mod login_record_tests;
