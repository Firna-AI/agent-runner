//! Codex homes, credentials, and App Server startup.

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http::Uri;
use runner_core::protocol::credentials::{AccountClaims, LoginKind, TurnCredential};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::McpServer;
use runner_core::{AgentError, AgentSession, AgentStart, RunnerMcp};
use serde::Serialize;
use serde_json::{Value, json};

use crate::environment;
use crate::process::Process;
use crate::program::Program;
use crate::prompt::Prompts;
use crate::session::Session;
use crate::storage::{self, Storage};

use super::session::Codex;

pub(crate) const VERSION: &str = "0.170.0";
const CUSTOM_PROVIDER: &str = "runner_gateway";

pub(super) struct Login {
    kind: LoginKind,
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

#[derive(Clone, Copy, Serialize)]
struct ProjectTrust {
    trust_level: &'static str,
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

pub(crate) async fn start(
    program: &Program,
    directory: &Path,
    storage: Arc<Storage>,
    prompts: Prompts,
    mut request: AgentStart,
) -> Result<Box<dyn AgentSession>, AgentError> {
    let directory = tokio::fs::canonicalize(directory)
        .await
        .or(Err(AgentError::Failed))?;
    let mut command = program.command();
    environment::configure(&mut command, &request).await?;
    let servers = environment::servers(
        &request.settings,
        std::mem::take(&mut request.mcp_servers),
        &request.runner_mcp,
    )
    .await?;
    let files = storage.temporary()?;
    let shared = storage.home("codex")?;
    for name in ["sessions", "archived_sessions"] {
        let target = shared.join(name);
        storage::private_dir(&target)?;
        symlink(target, files.path().join(name)).or(Err(AgentError::Failed))?;
    }
    let login = Login::prepare(files.path(), shared, &request.credential, servers)?;
    command
        .arg("-c")
        .arg(project_trust_override(&directory)?)
        .arg("-c")
        .arg(format!("mcp_servers.{}.enabled=true", RunnerMcp::NAME))
        .arg("app-server")
        .current_dir(&directory)
        .env("CODEX_HOME", files.path());
    environment::record_agent_environment(&mut command, &request.runner_mcp)?;
    let provider = Codex::new(request, login, directory, prompts);
    let process = Process::spawn(command, files, storage)?;
    Ok(Session::launch(process, Box::new(provider)))
}

/// Disable project layers, whose MCP tables merge even when overridden by a launch flag.
fn project_trust_override(directory: &Path) -> Result<String, AgentError> {
    let untrusted = ProjectTrust {
        trust_level: "untrusted",
    };
    let projects = directory
        .ancestors()
        .map(|path| Ok((path.to_str().ok_or(AgentError::Failed)?, untrusted)))
        .collect::<Result<BTreeMap<_, _>, AgentError>>()?;
    let projects = toml::Value::try_from(projects).or(Err(AgentError::Failed))?;
    Ok(format!("projects={projects}"))
}

impl Login {
    fn prepare(
        home: &Path,
        shared: PathBuf,
        credential: &TurnCredential,
        servers: BTreeMap<String, McpServer>,
    ) -> Result<Self, AgentError> {
        let gateway = gateway_uri(&credential.gateway_url).ok_or(AgentError::Failed)?;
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
        let chatgpt_url = if credential.login_kind == LoginKind::Token {
            let account = credential.account.as_ref().ok_or(AgentError::Failed)?;
            write_auth(home, &credential.token, account)?;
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
            kind: credential.login_kind,
            provider: config.model_provider,
            chatgpt_url,
        })
    }

    pub(super) fn kind(&self) -> LoginKind {
        self.kind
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
