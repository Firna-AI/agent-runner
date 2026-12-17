//! Environment and MCP settings for the child programs.

mod mcp;

use std::env;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use runner_core::git_credentials::GitCredentialConfig;
use runner_core::{AgentError, AgentSettings, AgentStart, RunnerMcp};
use tokio::{fs, process::Command};

use crate::{Driver, machine_login};

pub(crate) use self::mcp::servers;

const AUTHOR: [(&str, &str); 2] = [
    ("GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL"),
    ("GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"),
];
const GITHUB_LOGINS: [&str; 4] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
];
const PROVIDER_LOGINS: [&str; 8] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_FOUNDRY_API_KEY",
    "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    "CODEX_API_KEY",
    "OPENAI_API_KEY",
];

impl Driver {
    /// Check the runner environment and the agent env file for login variables.
    pub async fn has_login_environment(settings: &AgentSettings) -> bool {
        if env::vars_os().any(|(name, _)| name.to_str().is_some_and(login_name)) {
            return true;
        }
        let Some(path) = &settings.env_file else {
            return false;
        };
        fs::read_to_string(path)
            .await
            .is_ok_and(|source| assignments(&source).any(|(name, _)| login_name(name)))
    }
}

fn login_name(name: &str) -> bool {
    GITHUB_LOGINS.contains(&name) || PROVIDER_LOGINS.contains(&name)
}

pub(crate) fn inherit(command: &mut Command) {
    inherit_matching(command, allowed);
}

fn inherit_matching(command: &mut Command, allowed: fn(&OsStr) -> bool) {
    command
        .env_clear()
        .envs(env::vars_os().filter(|(name, _)| allowed(name)));
}

fn allowed(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    ![
        "ANTHROPIC_",
        "CLAUDE_",
        "OPENAI_",
        "CODEX_",
        "AGENT_RUNNER_",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
        && name != "CLAUDECODE"
        && !GITHUB_LOGINS.contains(&name.as_ref())
        && !AUTHOR
            .iter()
            .any(|(key, email)| name == *key || name == *email)
}

pub(crate) async fn configure(
    command: &mut Command,
    request: &AgentStart,
) -> Result<(), AgentError> {
    let allowed = if request.credential.gateway().is_none() {
        machine_login::allowed
    } else {
        allowed
    };
    configure_variables(command, request.settings.env_file.as_deref(), allowed).await?;
    if let Some(author) = request
        .commit_author
        .as_ref()
        .filter(|author| author.is_valid())
    {
        for (name, email) in AUTHOR {
            command.env(name, &author.name).env(email, &author.email);
        }
    }
    if let Some(config) = request.git_credential_config() {
        append_git_config(command, config)?;
    }
    Ok(())
}

/// Load inherited and file variables with the same name filter.
pub(crate) async fn configure_variables(
    command: &mut Command,
    env_file: Option<&Path>,
    allowed: fn(&OsStr) -> bool,
) -> Result<(), AgentError> {
    inherit_matching(command, allowed);
    if let Some(path) = env_file {
        let source = fs::read_to_string(path).await.or(Err(AgentError::Failed))?;
        command.envs(file_environment(&source, allowed));
    }
    Ok(())
}

fn file_environment(
    source: &str,
    allowed: fn(&OsStr) -> bool,
) -> impl Iterator<Item = (&str, &str)> {
    assignments(source).filter(move |(key, _)| allowed(OsStr::new(key)))
}

fn assignments(source: &str) -> impl Iterator<Item = (&str, &str)> {
    source.lines().filter_map(assignment)
}

fn append_git_config(
    command: &mut Command,
    config: GitCredentialConfig<'_>,
) -> Result<(), AgentError> {
    let entries = config.entries();
    let parameters = command
        .as_std()
        .get_envs()
        .find(|(name, _)| *name == "GIT_CONFIG_PARAMETERS")
        .and_then(|(_, value)| value)
        .filter(|value| !value.is_empty());
    if let Some(parameters) = parameters {
        let mut parameters = parameters.to_os_string();
        for (key, value) in entries {
            parameters.push(" '");
            parameters.push(key);
            parameters.push("'=");
            parameters.push(quote_git_parameter(&value));
        }
        command.env("GIT_CONFIG_PARAMETERS", parameters);
        return Ok(());
    }

    let count = command
        .as_std()
        .get_envs()
        .find(|(name, _)| *name == "GIT_CONFIG_COUNT")
        .and_then(|(_, value)| value)
        .and_then(OsStr::to_str)
        .and_then(|value| value.trim_start().parse::<usize>().ok())
        .unwrap_or_default();
    let total = count.checked_add(entries.len()).ok_or(AgentError::Failed)?;
    for (index, (key, value)) in (count..total).zip(entries) {
        command
            .env(format!("GIT_CONFIG_KEY_{index}"), key)
            .env(format!("GIT_CONFIG_VALUE_{index}"), value);
    }
    command.env("GIT_CONFIG_COUNT", total.to_string());
    Ok(())
}

fn quote_git_parameter(value: &OsStr) -> OsString {
    let mut quoted = vec![b'\''];
    for &byte in value.as_bytes() {
        if matches!(byte, b'\'' | b'!') {
            quoted.extend_from_slice(&[b'\'', b'\\', byte, b'\'']);
        } else {
            quoted.push(byte);
        }
    }
    quoted.push(b'\'');
    OsString::from_vec(quoted)
}

fn assignment(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    let (name, value) = line.split_once('=')?;
    let name = name.trim_end();
    let first = name.as_bytes().first()?;
    if (!first.is_ascii_alphabetic() && *first != b'_')
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    let value = value.trim();
    let unquoted = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| {
            value
                .strip_prefix('\'')
                .and_then(|value| value.strip_suffix('\''))
        });
    Some((name, unquoted.unwrap_or(value)))
}

pub(crate) fn record_agent_environment(
    command: &mut Command,
    runner: &RunnerMcp,
) -> Result<(), AgentError> {
    for (name, value) in runner.env() {
        command.env(name, value.expose());
    }
    let environment = command
        .as_std()
        .get_envs()
        .filter_map(|(name, value)| value.map(|value| (name.to_owned(), value.to_owned())))
        .collect();
    runner.set_agent_environment(environment)
}

#[cfg(test)]
#[path = "_tests_/environment_tests.rs"]
mod environment_tests;
