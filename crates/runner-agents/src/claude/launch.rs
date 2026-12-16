//! Claude stream-json flags and the gateway profile pair.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

#[cfg(feature = "live")]
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::credentials::{PromptCacheTtl, TurnLoginKind, parse_gateway_url};
#[cfg(feature = "live")]
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::{AgentChoice, Effort, McpServer};
use runner_core::{AgentError, AgentSession, AgentStart, Conversation};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::agent_processes::AgentProcesses;
use crate::environment;
#[cfg(feature = "live")]
use crate::measure;
use crate::opening::Opening;
use crate::process::Process;
use crate::program::Program;
use crate::session::Session;
use crate::storage::{self, Storage};

use super::session::Claude;

/// Start a Claude turn with the driver's process handle.
pub(crate) async fn start(
    program: &Program,
    directory: &Path,
    storage: Arc<Storage>,
    processes: &AgentProcesses,
    mut request: AgentStart,
) -> Result<Box<dyn AgentSession>, AgentError> {
    let gateway = request
        .credential
        .gateway()
        .map(|credential| {
            parse_gateway_url(&credential.gateway_url)
                .map(|url| (credential, url))
                .ok_or(AgentError::Failed)
        })
        .transpose()?;
    let mut command = program.command();
    environment::configure(&mut command, &request).await?;
    let servers = environment::servers(
        &request.settings,
        std::mem::take(&mut request.mcp_servers),
        &request.runner_mcp,
    )
    .await?;
    let files = storage.temporary()?;
    let login_kind = request.credential.login_kind();
    if let Some((credential, gateway)) = gateway {
        let profile = files.path().join("profile");
        storage::private_dir(&profile)?;
        let configs = profile.join("configs");
        let credentials = profile.join("credentials");
        storage::private_dir(&configs)?;
        storage::private_dir(&credentials)?;
        storage::json(
            &configs.join("turn.json"),
            &json!({
                "base_url": gateway.as_str(),
                "authentication": { "type": "user_oauth" },
            }),
        )?;
        storage::json(
            &credentials.join("turn.json"),
            &json!({
                "access_token": credential.token,
            }),
        )?;
        command
            .env("ANTHROPIC_CONFIG_DIR", &profile)
            .env("ANTHROPIC_PROFILE", "turn");
        if login_kind == TurnLoginKind::Token
            || credential.prompt_cache_ttl == Some(PromptCacheTtl::OneHour)
        {
            command.env("CLAUDE_CODE_PROMPT_CACHE_TTL", "1h");
        }
    }
    let mcp_file = files.path().join("mcp.json");
    storage::json(&mcp_file, &json!({"mcpServers": mcp_config(servers)}))?;

    configure_command(
        &mut command,
        directory,
        &storage,
        &request.choice,
        request.conversation.as_ref(),
        login_kind,
    )?;
    command.arg("--mcp-config").arg(mcp_file);
    if let Some(directory) = &request.skill_directory {
        command.arg("--add-dir").arg(directory);
    }
    environment::record_agent_environment(&mut command, &request.runner_mcp)?;
    let process = Process::spawn(command, files, storage, processes)?;
    let provider = Claude::new(Opening::for_turn(request), login_kind);
    Ok(Session::launch(process, Box::new(provider)))
}

#[cfg(feature = "live")]
/// Start a Claude measurement with its own process handle.
pub(crate) async fn start_measurement(
    program: &Program,
    directory: &Path,
    storage: Arc<Storage>,
    processes: &AgentProcesses,
    opening: Opening,
    kind: LoginKind,
    login: SensitiveString,
) -> Result<Box<dyn AgentSession>, AgentError> {
    let mut command = program.command();
    environment::inherit(&mut command);
    configure_command(
        &mut command,
        directory,
        &storage,
        &opening.choice,
        None,
        kind.into(),
    )?;
    command.env("ANTHROPIC_BASE_URL", "https://api.anthropic.com");
    let variable = match kind {
        LoginKind::ApiKey => "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
        LoginKind::Token => "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    };
    let login_pipe = measure::login_pipe(&mut command, variable)?;
    let files = storage.temporary()?;
    let mut process = Process::spawn(command, files, storage, processes)?;
    if let Err(error) = measure::write_login(login_pipe, login).await {
        process.close().await;
        return Err(error);
    }
    let provider = Claude::new(opening, kind.into());
    Ok(Session::launch(process, Box::new(provider)))
}

fn configure_command(
    command: &mut Command,
    directory: &Path,
    storage: &Storage,
    choice: &AgentChoice,
    conversation: Option<&Conversation>,
    login_kind: TurnLoginKind,
) -> Result<(), AgentError> {
    let setting_sources = if login_kind == TurnLoginKind::Machine {
        "user,project,local"
    } else {
        command.env("CLAUDE_CONFIG_DIR", storage.home("claude")?);
        "project"
    };
    command
        .current_dir(directory)
        .env("CLAUDE_CODE_ENTRYPOINT", "sdk-cli")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("DISABLE_AUTOUPDATER", "1")
        .env("CLAUDE_CODE_STARTUP_FAILURE_RESULTS", "1")
        .env("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1")
        .args([
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--await-initialize",
            "--include-partial-messages",
            "--permission-mode",
            "bypassPermissions",
            "--allow-dangerously-skip-permissions",
            "--setting-sources",
            setting_sources,
            "--strict-mcp-config",
            "--model",
            &choice.model,
        ])
        .arg("--settings")
        .arg(
            json!({"fastMode": choice.fast, "ultracode": choice.effort == Effort::Ultra})
                .to_string(),
        );
    if let Some(effort) = effort(choice.effort) {
        command.args(["--effort", effort]);
    }
    if let Some(conversation) = conversation {
        command.arg("--resume").arg(&conversation.reference);
    }
    Ok(())
}

pub(super) fn effort(effort: Effort) -> Option<&'static str> {
    Some(match effort {
        Effort::None => return None,
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh => "xhigh",
        Effort::Max | Effort::Ultra => "max",
    })
}

fn mcp_config(servers: BTreeMap<String, McpServer>) -> BTreeMap<String, Value> {
    servers
        .into_iter()
        .map(|(name, server)| {
            let config = match server {
                McpServer::Stdio { command, args, env } => json!({
                    "type": "stdio", "command": command, "args": args, "env": env,
                }),
                McpServer::Http { url, headers } => json!({
                    "type": "http", "url": url, "headers": headers,
                }),
            };
            (name, config)
        })
        .collect()
}
