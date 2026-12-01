//! Environment and MCP settings for the child programs.

use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};

use runner_core::git_credentials::GitCredentialConfig;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::McpServer;
use runner_core::{AgentError, AgentSettings, AgentStart, RunnerMcp};
use serde::Deserialize;
use serde_json::Value;
use tokio::{fs, process::Command};

use crate::Driver;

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
    inherit(command);
    if let Some(path) = &request.settings.env_file {
        let source = fs::read_to_string(path).await.or(Err(AgentError::Failed))?;
        command.envs(file_environment(&source));
    }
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

fn file_environment(source: &str) -> impl Iterator<Item = (&str, &str)> {
    assignments(source).filter(|(key, _)| allowed(OsStr::new(key)))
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpFile {
    mcp_servers: BTreeMap<String, Value>,
}

pub(crate) async fn servers(
    settings: &AgentSettings,
    turn: BTreeMap<String, McpServer>,
    runner: &RunnerMcp,
) -> Result<BTreeMap<String, McpServer>, AgentError> {
    let mut entries = BTreeMap::new();
    if !settings.mcp_entries.is_empty() {
        let file = match &settings.mcp_file {
            Some(path) => fs::read(path)
                .await
                .ok()
                .and_then(|data| serde_json::from_slice::<McpFile>(&data).ok()),
            None => None,
        };
        for name in &settings.mcp_entries {
            let entry = file.as_ref().and_then(|file| file.mcp_servers.get(name));
            if let Some(server) = entry.and_then(read_mcp) {
                entries.insert(name.clone(), server);
            } else {
                tracing::warn!(
                    "[runner-agents/environment] a configured MCP entry is missing or invalid"
                );
            }
        }
    }
    entries.extend(turn);
    if entries.remove(RunnerMcp::NAME).is_some() {
        tracing::warn!("[runner-agents/environment] the runner MCP server name is reserved");
    }
    let command = runner.command().to_str().ok_or(AgentError::Failed)?;
    entries.insert(
        RunnerMcp::NAME.to_owned(),
        McpServer::Stdio {
            command: command.to_owned(),
            args: runner
                .args()
                .into_iter()
                .map(SensitiveString::new)
                .collect(),
            env: runner.env(),
        },
    );
    Ok(entries)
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

fn read_mcp(entry: &Value) -> Option<McpServer> {
    let mut entry = entry.as_object()?.clone();
    if entry
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| !matches!(kind, "stdio" | "http"))
    {
        return None;
    }
    if entry.contains_key("command") {
        entry
            .entry("args")
            .or_insert_with(|| Value::Array(Vec::new()));
        entry
            .entry("env")
            .or_insert_with(|| Value::Object(Default::default()));
    } else if entry.contains_key("url") {
        entry
            .entry("headers")
            .or_insert_with(|| Value::Object(Default::default()));
    }
    serde_json::from_value(Value::Object(entry)).ok()
}

#[cfg(test)]
mod tests {
    use super::{OsStr, allowed, assignments, file_environment};

    #[test]
    fn excludes_github_logins_from_inherited_and_file_environment() {
        let source = "export GH_TOKEN=fixture\nGITHUB_TOKEN='fixture'\n\
                      GH_ENTERPRISE_TOKEN=fixture\nGITHUB_ENTERPRISE_TOKEN=fixture\n\
                      FIXTURE_FLAG=kept\n";
        for (name, _) in assignments(source).take(4) {
            assert!(!allowed(OsStr::new(name)), "{name}");
        }
        assert_eq!(
            file_environment(source).collect::<Vec<_>>(),
            [("FIXTURE_FLAG", "kept")]
        );
    }
}
