//! Private Codex configuration and account credentials.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http::Uri;
use runner_core::AgentError;
use runner_core::protocol::credentials::{AccountClaims, LoginKind};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::McpServer;
use serde::Serialize;
use serde_json::{Value, json};

use crate::storage;

const CUSTOM_PROVIDER: &str = "runner_gateway";

pub(super) struct Login {
    pub(super) provider: &'static str,
    pub(super) chatgpt_url: Option<Uri>,
}

#[derive(Serialize)]
struct Config {
    model_provider: &'static str,
    model_providers: BTreeMap<&'static str, ModelProvider>,
    chatgpt_base_url: Option<String>,
    openai_base_url: Option<String>,
    cli_auth_credentials_store: &'static str,
    sqlite_home: PathBuf,
    features: Features,
    mcp_servers: BTreeMap<String, Server>,
}

#[derive(Serialize)]
struct Features {
    enable_request_compression: bool,
}

#[derive(Serialize)]
struct ModelProvider {
    name: &'static str,
    base_url: String,
    wire_api: &'static str,
    requires_openai_auth: bool,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Server {
    Stdio {
        command: String,
        args: Vec<SensitiveString>,
        env: BTreeMap<String, SensitiveString>,
    },
    Http {
        url: SensitiveString,
        http_headers: BTreeMap<String, SensitiveString>,
    },
}

impl Login {
    pub(super) fn prepare(
        home: &Path,
        shared: PathBuf,
        gateway_url: &str,
        chatgpt: Option<(&SensitiveString, &AccountClaims)>,
        servers: BTreeMap<String, McpServer>,
    ) -> Result<Self, AgentError> {
        let gateway = gateway_uri(gateway_url).ok_or(AgentError::Failed)?;
        let mut config = Config {
            model_provider: CUSTOM_PROVIDER,
            model_providers: BTreeMap::new(),
            chatgpt_base_url: None,
            openai_base_url: None,
            cli_auth_credentials_store: "ephemeral",
            sqlite_home: shared,
            features: Features {
                enable_request_compression: false,
            },
            mcp_servers: servers
                .into_iter()
                .map(|(name, server)| (name, server_config(server)))
                .collect(),
        };
        let chatgpt_url = if let Some((token, account)) = chatgpt {
            write_auth(home, token, account)?;
            let endpoint = format!("{}/backend-api", gateway.to_string().trim_end_matches('/'));
            config.model_provider = "openai";
            config.chatgpt_base_url = Some(endpoint.clone());
            config.openai_base_url = Some(format!("{endpoint}/codex"));
            config.cli_auth_credentials_store = "file";
            Some(gateway_uri(&endpoint).ok_or(AgentError::Failed)?)
        } else {
            config.model_providers.insert(
                CUSTOM_PROVIDER,
                ModelProvider {
                    name: "Runner gateway",
                    base_url: gateway.to_string(),
                    wire_api: "responses",
                    requires_openai_auth: true,
                },
            );
            None
        };
        let contents = toml::to_string(&config).or(Err(AgentError::Failed))?;
        storage::write(&home.join("config.toml"), contents.as_bytes())?;
        Ok(Self {
            provider: config.model_provider,
            chatgpt_url,
        })
    }

    pub(super) fn kind(&self) -> LoginKind {
        if self.chatgpt_url.is_some() {
            LoginKind::Token
        } else {
            LoginKind::ApiKey
        }
    }
}

pub(super) fn gateway_uri(value: &str) -> Option<Uri> {
    let uri: Uri = value.trim_end_matches('/').parse().ok()?;
    if !matches!(uri.scheme_str(), Some("http" | "https"))
        || uri.authority()?.as_str().contains('@')
        || uri.query().is_some()
    {
        return None;
    }
    Some(uri)
}

fn write_auth(
    home: &Path,
    token: &SensitiveString,
    account: &AccountClaims,
) -> Result<(), AgentError> {
    let header = encode(&json!({"alg": "none", "typ": "JWT"}))?;
    let claims = encode(&json!({
        "email": account.email,
        "https://api.openai.com/auth": {
            "chatgpt_account_id": account.account_id,
            "chatgpt_plan_type": account.plan_type,
            "chatgpt_user_id": account.user_id,
        },
    }))?;
    storage::json(
        &home.join("auth.json"),
        &json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": {
                "id_token": format!("{header}.{claims}.placeholder"),
                "access_token": token,
                "refresh_token": "runner-no-refresh",
                "account_id": account.account_id,
            },
            "last_refresh": "9999-12-31T23:59:59Z",
        }),
    )
}

fn encode(value: &Value) -> Result<String, AgentError> {
    Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).or(Err(AgentError::Failed))?))
}

fn server_config(server: McpServer) -> Server {
    match server {
        McpServer::Stdio { command, args, env } => Server::Stdio { command, args, env },
        McpServer::Http { url, headers } => Server::Http {
            url,
            http_headers: headers,
        },
    }
}
