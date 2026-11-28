//! Query the Codex app server for the enabled skills in a workspace.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use runner_core::async_trait;
use runner_core::protocol::limits::MAX_TRANSPORT_BYTES;
use runner_core::protocol::optional_reports::Skill;
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};

use crate::error::{Error, Result};
use crate::program::{ProcessGroup, isolated};

use super::local::{Entry, provider_entry};

#[async_trait]
pub(super) trait CodexDiscovery: Send + Sync {
    async fn list(&self, root: &Path) -> Result<Vec<Entry>>;
}

pub(super) struct AppServer(pub(super) PathBuf);

#[derive(Deserialize)]
struct RpcResponse {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    result: Option<Value>,
}

#[derive(Deserialize)]
struct SkillsResult {
    data: Vec<SkillsPage>,
}

#[derive(Deserialize)]
struct SkillsPage {
    skills: Vec<Value>,
}

#[derive(Deserialize)]
struct ServerSkill {
    name: String,
    description: String,
    path: PathBuf,
    enabled: bool,
}

#[async_trait]
impl CodexDiscovery for AppServer {
    async fn list(&self, root: &Path) -> Result<Vec<Entry>> {
        let home = tempdir()?;
        let root = root.canonicalize()?;
        let mut child = isolated(&self.0, home.path())
            .current_dir(&root)
            .env("CODEX_HOME", home.path())
            .args([
                "app-server",
                "-c",
                "cli_auth_credentials_store=\"ephemeral\"",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let _group = ProcessGroup::for_child(&child);
        let mut input = child.stdin.take().ok_or(Error::Unavailable)?;
        let output = child.stdout.take().ok_or(Error::Unavailable)?;
        let skills = tokio::time::timeout(Duration::from_secs(5), ask(&root, &mut input, output))
            .await
            .or(Err(Error::Unavailable))??;
        tokio::task::spawn_blocking(move || {
            skills
                .data
                .into_iter()
                .flat_map(|page| page.skills)
                .filter_map(|skill| serde_json::from_value::<ServerSkill>(skill).ok())
                .filter(|skill| skill.enabled)
                .filter_map(|skill| {
                    provider_entry(
                        &root,
                        skill.path,
                        Skill {
                            name: skill.name,
                            description: skill.description,
                            manual_only: None,
                        },
                    )
                    .ok()
                })
                .collect()
        })
        .await
        .or(Err(Error::Unavailable))
    }
}

async fn ask(root: &Path, input: &mut ChildStdin, output: ChildStdout) -> Result<SkillsResult> {
    let cwd = root.to_str().ok_or(Error::Unavailable)?;
    let mut output = BufReader::new(output.take(MAX_TRANSPORT_BYTES as u64 + 1));
    send(input, json!({ "id": 1, "method": "initialize", "params": {
        "clientInfo": { "name": "agent-runner", "title": "Agent runner", "version": env!("CARGO_PKG_VERSION") },
        "capabilities": { "experimentalApi": true }
    } })).await?;
    response(&mut output, 1).await?;
    send(input, json!({ "method": "initialized" })).await?;
    send(input, json!({ "id": 2, "method": "skills/list", "params": { "cwds": [cwd], "forceReload": true } })).await?;
    let value = response(&mut output, 2).await?;
    serde_json::from_value(value).or(Err(Error::Unavailable))
}

async fn send(input: &mut ChildStdin, request: Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(&request).or(Err(Error::Unavailable))?;
    bytes.push(b'\n');
    input.write_all(&bytes).await?;
    Ok(())
}

async fn response(output: &mut BufReader<tokio::io::Take<ChildStdout>>, id: u32) -> Result<Value> {
    let mut line = Vec::new();
    loop {
        if output.read_until(b'\n', &mut line).await? == 0 || !line.ends_with(b"\n") {
            return Err(Error::Unavailable);
        }
        let reply: RpcResponse = serde_json::from_slice(&line).or(Err(Error::Unavailable))?;
        if reply.id.as_ref().and_then(Value::as_u64) == Some(u64::from(id)) {
            return reply.result.ok_or(Error::Unavailable);
        }
        line.clear();
    }
}
