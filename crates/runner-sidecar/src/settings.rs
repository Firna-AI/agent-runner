//! Startup configuration owned by the sidecar operator.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::http::HeaderValue;
use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use serde::Deserialize;

use crate::endpoint::parse_endpoint;
use crate::error::Error;
use crate::logins::{Credential, Logins, ModelLogin};
use crate::oauth::provider::{Format, RefreshRequest};
use crate::oauth::store::CredentialFile;
use crate::oauth::{Login, valid_secret};
use crate::revocation::DEFAULT_RETENTION;
use crate::token::Keyring;

const ANTHROPIC: &str = "https://api.anthropic.com";
const OPENAI: &str = "https://api.openai.com/v1";
const CHATGPT: &str = "https://chatgpt.com";
const CLAUDE_REFRESH: &str = "https://platform.claude.com/v1/oauth/token";
const CLAUDE_CLIENT: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CHATGPT_REFRESH: &str = "https://auth.openai.com/oauth/token";
const CHATGPT_CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const GITHUB_REFRESH: &str = "https://github.com/login/oauth/access_token";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    listen: SocketAddr,
    revocations_file: Option<PathBuf>,
    revocation_retention_seconds: Option<u64>,
    keys: BTreeMap<String, String>,
    #[serde(default)]
    logins: Vec<Model>,
    #[serde(default)]
    github_logins: Vec<GitHub>,
}

/// The deny-list file and the time to keep each record after expiry.
pub(crate) struct RevocationSettings {
    pub(crate) path: PathBuf,
    pub(crate) retention: Duration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    id: String,
    agent: Agent,
    kind: LoginKind,
    upstream: Option<String>,
    api_key: Option<SensitiveString>,
    token_file: Option<PathBuf>,
    account_id: Option<String>,
    refresh_url: Option<String>,
    client_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitHub {
    id: String,
    token_file: PathBuf,
    client_id: String,
    client_secret: SensitiveString,
    refresh_url: Option<String>,
}

pub(crate) async fn load(
    path: &Path,
) -> Result<(SocketAddr, Keyring, Logins, RevocationSettings), Error> {
    let path = tokio::fs::canonicalize(path)
        .await
        .or(Err(Error::SettingsFile))?;
    let metadata = tokio::fs::metadata(&path)
        .await
        .or(Err(Error::SettingsFile))?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(Error::SettingsFile);
    }
    let source = tokio::fs::read_to_string(&path)
        .await
        .or(Err(Error::SettingsFile))?;
    let settings: Settings = toml::from_str(&source).or(Err(Error::Settings))?;
    let directory = path.parent().ok_or(Error::SettingsFile)?;
    let revocations_path = match settings.revocations_file {
        Some(file) => directory.join(file),
        None => {
            let mut file = path.as_os_str().to_owned();
            file.push(".revocations.json");
            PathBuf::from(file)
        }
    };
    let revocations = RevocationSettings {
        path: revocations_path,
        retention: settings
            .revocation_retention_seconds
            .map_or(DEFAULT_RETENTION, Duration::from_secs),
    };
    let keys = Keyring::load(settings.keys)?;
    let mut models = BTreeMap::new();
    for settings in settings.logins {
        let (id, login) = settings.open(directory).await?;
        if id.is_empty() || models.insert(id, login).is_some() {
            return Err(Error::Settings);
        }
    }
    let mut github = BTreeMap::new();
    for settings in settings.github_logins {
        let (id, login) = settings.open(directory).await?;
        if id.is_empty() || github.insert(id, login).is_some() {
            return Err(Error::Settings);
        }
    }
    Ok((
        settings.listen,
        keys,
        Logins { models, github },
        revocations,
    ))
}

impl Model {
    async fn open(self, directory: &Path) -> Result<(String, ModelLogin), Error> {
        let default_upstream = match (self.agent, self.kind) {
            (Agent::Claude, _) => ANTHROPIC,
            (Agent::Codex, LoginKind::ApiKey) => OPENAI,
            (Agent::Codex, LoginKind::Token) => CHATGPT,
        };
        let upstream = parse_endpoint(self.upstream.as_deref().unwrap_or(default_upstream))?;
        let account_id = match (self.agent, self.kind, self.account_id.as_deref()) {
            (Agent::Codex, LoginKind::Token, Some(account))
                if !account.is_empty() && account.bytes().all(|byte| byte.is_ascii_graphic()) =>
            {
                Some(HeaderValue::from_str(account).or(Err(Error::Settings))?)
            }
            (Agent::Codex, LoginKind::Token, _) | (_, _, Some(_)) => return Err(Error::Settings),
            (_, _, None) => None,
        };
        let credential = match (self.kind, self.api_key, self.token_file) {
            (LoginKind::ApiKey, Some(key), None)
                if valid_secret(&key) && self.refresh_url.is_none() && self.client_id.is_none() =>
            {
                Credential::Key(key)
            }
            (LoginKind::Token, None, Some(path)) => {
                let (format, default_url, default_client) = match self.agent {
                    Agent::Claude => (Format::Claude, CLAUDE_REFRESH, CLAUDE_CLIENT),
                    Agent::Codex => (Format::ChatGpt, CHATGPT_REFRESH, CHATGPT_CLIENT),
                };
                let spec = RefreshRequest {
                    format,
                    endpoint: parse_endpoint(self.refresh_url.as_deref().unwrap_or(default_url))?,
                    client_id: self.client_id.unwrap_or_else(|| default_client.to_owned()),
                    client_secret: None,
                };
                Credential::OAuth(open_tokens(directory.join(path), spec).await?)
            }
            _ => return Err(Error::Settings),
        };
        Ok((
            self.id,
            ModelLogin {
                agent: self.agent,
                upstream,
                custom_upstream: self.upstream.is_some(),
                account_id,
                credential,
            },
        ))
    }
}

impl GitHub {
    async fn open(self, directory: &Path) -> Result<(String, Login), Error> {
        if !valid_secret(&self.client_secret) {
            return Err(Error::Settings);
        }
        let spec = RefreshRequest {
            endpoint: parse_endpoint(self.refresh_url.as_deref().unwrap_or(GITHUB_REFRESH))?,
            client_id: self.client_id,
            client_secret: Some(self.client_secret),
            format: Format::GitHub,
        };
        Ok((
            self.id,
            open_tokens(directory.join(self.token_file), spec).await?,
        ))
    }
}

async fn open_tokens(path: PathBuf, request: RefreshRequest) -> Result<Login, Error> {
    if request.client_id.is_empty() {
        return Err(Error::Settings);
    }
    let (file, tokens) = CredentialFile::open(path).await?;
    Login::new(request, Arc::new(file), tokens).or(Err(Error::Store))
}
