//! Startup configuration owned by the sidecar operator.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use runner_protocol::credentials::LoginKind;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use serde::Deserialize;

use crate::endpoint::parse_endpoint;
use crate::error::Error;
use crate::file_logins::FileLoginStore;
use crate::login_record::{
    check_api_key, check_fixed_token, check_github_oauth_settings, check_model_oauth_settings,
    check_tokens,
};
use crate::logins::{GitHubLogin, LoginId, ModelCredential, ModelLogin};
use crate::oauth::store::CredentialFile;
use crate::revocation::DEFAULT_RETENTION;
use crate::token::Keyring;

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
    fixed_token: Option<SensitiveString>,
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
) -> Result<(SocketAddr, Keyring, FileLoginStore, RevocationSettings), Error> {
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
    let mut files = BTreeMap::new();
    let mut models = BTreeMap::new();
    for settings in settings.logins {
        let (id, login, file) = settings.open(directory).await?;
        if let Some(file) = file {
            files.insert(LoginId::Model(id.clone()), Arc::new(file));
        }
        if id.is_empty() || models.insert(id, login).is_some() {
            return Err(Error::Settings);
        }
    }
    let mut github = BTreeMap::new();
    for settings in settings.github_logins {
        let (id, login, file) = settings.open(directory).await?;
        files.insert(LoginId::GitHub(id.clone()), Arc::new(file));
        if id.is_empty() || github.insert(id, login).is_some() {
            return Err(Error::Settings);
        }
    }
    Ok((
        settings.listen,
        keys,
        FileLoginStore::new(models, github, files),
        revocations,
    ))
}

impl Model {
    async fn open(
        self,
        directory: &Path,
    ) -> Result<(String, ModelLogin, Option<CredentialFile>), Error> {
        let upstream = self.upstream.as_deref().map(parse_endpoint).transpose()?;
        let has_oauth_settings =
            self.account_id.is_some() || self.refresh_url.is_some() || self.client_id.is_some();
        let (credential, file) = match (self.kind, self.api_key, self.fixed_token, self.token_file)
        {
            (LoginKind::ApiKey, Some(key), None, None) if !has_oauth_settings => {
                check_api_key(&key)?;
                (ModelCredential::ApiKey(key), None)
            }
            (LoginKind::Token, None, Some(token), None) if !has_oauth_settings => {
                check_fixed_token(self.agent, &token)?;
                (ModelCredential::FixedToken(token), None)
            }
            (LoginKind::Token, None, None, Some(path)) => {
                let refresh_url = self
                    .refresh_url
                    .as_deref()
                    .map(parse_endpoint)
                    .transpose()?;
                check_model_oauth_settings(
                    self.agent,
                    self.account_id.as_deref(),
                    self.client_id.as_deref(),
                    refresh_url.as_ref(),
                )?;
                let (file, tokens) = CredentialFile::open(directory.join(path)).await?;
                check_tokens(&tokens)?;
                (
                    ModelCredential::OAuth {
                        tokens,
                        account_id: self.account_id,
                        refresh_url,
                        client_id: self.client_id,
                    },
                    Some(file),
                )
            }
            _ => return Err(Error::Settings),
        };
        let login = ModelLogin {
            agent: self.agent,
            upstream,
            credential,
        };
        Ok((self.id, login, file))
    }
}

impl GitHub {
    async fn open(self, directory: &Path) -> Result<(String, GitHubLogin, CredentialFile), Error> {
        let refresh_url = self
            .refresh_url
            .as_deref()
            .map(parse_endpoint)
            .transpose()?;
        check_github_oauth_settings(&self.client_id, &self.client_secret, refresh_url.as_ref())?;
        let (file, tokens) = CredentialFile::open(directory.join(self.token_file)).await?;
        check_tokens(&tokens)?;
        let login = GitHubLogin {
            tokens,
            client_id: self.client_id,
            client_secret: self.client_secret,
            refresh_url,
        };
        Ok((self.id, login, file))
    }
}
