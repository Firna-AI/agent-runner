//! Codex homes, credentials, and App Server startup.

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use runner_core::protocol::credentials::LoginKind;
#[cfg(feature = "live")]
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::{AgentError, AgentSession, AgentStart, RunnerMcp};
use serde::Serialize;
use tokio::process::Command;

use crate::agent_processes::AgentProcesses;
use crate::environment;
use crate::opening::Opening;
use crate::process::Process;
use crate::program::Program;
use crate::session::Session;
use crate::storage::{self, Storage};

use super::config::Login;
use super::session::Codex;

#[derive(Clone, Copy, Serialize)]
struct ProjectTrust {
    trust_level: &'static str,
}

/// Start a Codex turn with the driver's process handle.
pub(crate) async fn start(
    program: &Program,
    directory: &Path,
    storage: Arc<Storage>,
    processes: &AgentProcesses,
    mut request: AgentStart,
) -> Result<Box<dyn AgentSession>, AgentError> {
    let credential = request
        .credential
        .gateway()
        .ok_or(AgentError::Unavailable)?;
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
    let shared = configure_command(&mut command, &directory, &storage, files.path())?;
    let chatgpt = match credential.login_kind {
        LoginKind::Token => Some((
            &credential.token,
            credential.account.as_ref().ok_or(AgentError::Failed)?,
        )),
        LoginKind::ApiKey => None,
    };
    let login = Login::prepare(
        files.path(),
        shared,
        &credential.gateway_url,
        chatgpt,
        servers,
    )?;
    command
        .arg("-c")
        .arg(format!("mcp_servers.{}.enabled=true", RunnerMcp::NAME))
        .arg("app-server");
    environment::record_agent_environment(&mut command, &request.runner_mcp)?;
    let api_key = (credential.login_kind == LoginKind::ApiKey).then(|| credential.token.clone());
    let provider = Codex::new(Opening::for_turn(request), login, api_key, directory);
    let process = Process::spawn(command, files, storage, processes)?;
    Ok(Session::launch(process, Box::new(provider)))
}

#[cfg(feature = "live")]
/// Start a Codex measurement with its own process handle.
pub(crate) async fn start_measurement(
    program: &Program,
    directory: &Path,
    storage: Arc<Storage>,
    processes: &AgentProcesses,
    opening: Opening,
    api_key: SensitiveString,
) -> Result<Box<dyn AgentSession>, AgentError> {
    let directory = tokio::fs::canonicalize(directory)
        .await
        .or(Err(AgentError::Failed))?;
    let mut command = program.command();
    environment::inherit(&mut command);
    let files = storage.temporary()?;
    let shared = configure_command(&mut command, &directory, &storage, files.path())?;
    command.arg("app-server");
    let login = Login::prepare(
        files.path(),
        shared,
        "https://api.openai.com/v1",
        None,
        BTreeMap::new(),
    )?;
    let provider = Codex::new(opening, login, Some(api_key), directory);
    let process = Process::spawn(command, files, storage, processes)?;
    Ok(Session::launch(process, Box::new(provider)))
}

fn configure_command(
    command: &mut Command,
    directory: &Path,
    storage: &Storage,
    home: &Path,
) -> Result<PathBuf, AgentError> {
    let shared = storage.home("codex")?;
    for name in ["sessions", "archived_sessions"] {
        let target = shared.join(name);
        storage::private_dir(&target)?;
        symlink(target, home.join(name)).or(Err(AgentError::Failed))?;
    }
    command
        .arg("-c")
        .arg(project_trust_override(directory)?)
        .current_dir(directory)
        .env("CODEX_HOME", home);
    Ok(shared)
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
