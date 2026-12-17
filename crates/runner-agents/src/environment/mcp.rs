//! Load the configured MCP servers and add the runner server to the turn.

use std::collections::BTreeMap;

use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::McpServer;
use runner_core::{AgentError, AgentSettings, RunnerMcp};
use serde::Deserialize;
use serde_json::Value;
use tokio::fs;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpFile {
    mcp_servers: BTreeMap<String, Value>,
}

/// Build the MCP server map for an agent turn.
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
                .iter()
                .cloned()
                .map(SensitiveString::new)
                .collect(),
            env: runner.env(),
        },
    );
    Ok(entries)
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
