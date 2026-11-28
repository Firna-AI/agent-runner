//! Credentials selected by signed login IDs.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::HeaderValue;
use reqwest::Url;
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;

use crate::oauth::{Login, LoginUnavailable, OAuth, Tokens};

pub(crate) struct Logins {
    pub(crate) models: BTreeMap<String, ModelLogin>,
    pub(crate) github: BTreeMap<String, Login>,
}

pub(crate) struct ModelLogin {
    pub(crate) agent: Agent,
    pub(crate) upstream: Url,
    pub(crate) custom_upstream: bool,
    pub(crate) account_id: Option<HeaderValue>,
    pub(crate) credential: Credential,
}

impl ModelLogin {
    pub(crate) fn kind(&self) -> LoginKind {
        match self.credential {
            Credential::Key(_) => LoginKind::ApiKey,
            Credential::OAuth(_) => LoginKind::Token,
        }
    }
}

pub(crate) enum Credential {
    Key(SensitiveString),
    OAuth(Login),
}

impl Credential {
    pub(crate) async fn access(&self, oauth: &Arc<OAuth>) -> Result<Access<'_>, LoginUnavailable> {
        match self {
            Self::Key(key) => Ok(Access::Key(key)),
            Self::OAuth(login) => Ok(Access::OAuth(login.current(oauth).await?)),
        }
    }
}

pub(crate) enum Access<'a> {
    Key(&'a SensitiveString),
    OAuth(Arc<Tokens>),
}

impl Access<'_> {
    pub(crate) fn value(&self) -> &str {
        match self {
            Self::Key(key) => key.expose(),
            Self::OAuth(tokens) => tokens.access_token.expose(),
        }
    }

    pub(crate) fn refresh_value(&self) -> Option<&str> {
        match self {
            Self::Key(_) => None,
            Self::OAuth(tokens) => Some(tokens.refresh_token.expose()),
        }
    }
}
