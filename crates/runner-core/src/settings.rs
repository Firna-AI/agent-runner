//! Typed runner settings shared by embedders and the CLI.

use std::collections::BTreeSet;
use std::path::PathBuf;

use runner_protocol::ids::{RootId, RunnerId};
use serde::Deserialize;

use crate::error::Error;
use crate::file_service::OrgSkillsSettings;
use crate::runtime::stats::StatsSettings;

/// Settings accepted by an embedded runner or deserialized from TOML.
#[derive(Clone, Deserialize)]
pub struct Settings {
    /// Runner identity and persistent state location.
    pub runner: RunnerSettings,
    /// Outbound connection settings.
    #[serde(default)]
    pub connection: ConnectionSettings,
    /// Configured roots in report order, with the repository first.
    pub roots: Vec<RootSettings>,
    /// Agent program and input settings for drivers.
    #[serde(default)]
    pub agents: AgentSettings,
    /// File settings passed to the file service.
    #[serde(default)]
    pub files: FileSettings,
    /// Restore marker used by the file service in builds with the `boat` feature.
    #[serde(default)]
    pub boat: RestoreSettings,
    /// Resource reporting interval.
    #[serde(default)]
    pub stats: StatsSettings,
    /// Listening-port reporting gate.
    #[serde(default)]
    pub ports: Gate,
    /// Skill reporting gate.
    #[serde(default)]
    pub skills: Gate,
    /// Organization skill repository configuration for builds that include it.
    #[serde(default)]
    pub org_skills: OrgSkillsSettings,
    /// Self-update configuration.
    #[serde(default)]
    pub update: UpdateSettings,
}

impl Settings {
    /// Check the runner state location and the configured roots.
    pub fn validate(&self) -> Result<(), Error> {
        if self.runner.state_file.as_os_str().is_empty() {
            return Err(Error::Settings("runner.state_file"));
        }
        let mut ids = BTreeSet::new();
        if self.roots.is_empty()
            || self
                .roots
                .iter()
                .any(|root| !root.path.is_absolute() || !ids.insert(&root.id))
        {
            return Err(Error::Settings("roots"));
        }
        Ok(())
    }
}

/// Identity and state file for one runner.
#[derive(Clone, Deserialize)]
pub struct RunnerSettings {
    /// The ID offered to the backend.
    pub id: RunnerId,
    /// The atomic state file path.
    pub state_file: PathBuf,
}

/// The configured transport kind.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    /// A WebSocket dialed by the runner.
    #[default]
    Websocket,
    /// Newline-framed standard input and output.
    Stdio,
    /// A Unix socket dialed by the runner.
    Unix,
}

/// Connection settings for a host-provided connector.
#[derive(Clone, Default, Deserialize)]
pub struct ConnectionSettings {
    /// The selected transport.
    #[serde(default)]
    pub transport: TransportKind,
    /// WebSocket endpoint.
    pub url: Option<String>,
    /// WebSocket bearer token file.
    pub token_file: Option<PathBuf>,
    /// Unix socket path.
    pub socket: Option<PathBuf>,
}

/// A file root provided to reporting services.
#[derive(Clone, Deserialize)]
pub struct RootSettings {
    /// The wire ID of this root.
    pub id: RootId,
    /// Its absolute path.
    pub path: PathBuf,
    /// The configured Git base branch, if any.
    pub base_branch: Option<String>,
}

/// Runtime file feature settings.
#[derive(Clone, Default, Deserialize)]
pub struct FileSettings {
    /// Enable the context folder.
    #[serde(default)]
    pub context_folder: bool,
    /// Directory for received attachments.
    pub attachments_dir: Option<PathBuf>,
}

/// Filesystem restore settings for builds with the `boat` feature.
#[derive(Clone, Deserialize)]
pub struct RestoreSettings {
    /// File whose appearance asks the file service to rebuild its watches.
    #[serde(default = "restore_marker")]
    pub restore_marker: PathBuf,
}

impl Default for RestoreSettings {
    fn default() -> Self {
        Self {
            restore_marker: restore_marker(),
        }
    }
}

fn restore_marker() -> PathBuf {
    PathBuf::from("/run/agent-runner/restore-ended")
}

/// A feature that is off by default.
#[derive(Clone, Default, Deserialize)]
pub struct Gate {
    /// Whether the feature is enabled.
    #[serde(default)]
    pub enabled: bool,
}

/// Self-update settings for the update service.
#[derive(Clone, Deserialize)]
pub struct UpdateSettings {
    /// Whether self-update is enabled.
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// Configured signed release feed.
    pub feed_url: Option<String>,
    /// Install folder for active and staged releases.
    pub root: Option<PathBuf>,
    /// Maximum time before the first valid welcome of a trial release.
    #[serde(default = "confirm_seconds")]
    pub confirm_seconds: u64,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            feed_url: None,
            root: None,
            confirm_seconds: confirm_seconds(),
        }
    }
}

fn confirm_seconds() -> u64 {
    600
}

fn enabled() -> bool {
    true
}

/// The executable setting for one agent.
#[derive(Clone, Default, Deserialize)]
pub struct AgentProgram {
    /// An explicit program path.
    pub path: Option<PathBuf>,
}

/// Program and input configuration shared with the agent driver.
#[derive(Clone, Default, Deserialize)]
pub struct AgentSettings {
    /// Claude program settings.
    #[serde(default)]
    pub claude: AgentProgram,
    /// Codex program settings.
    #[serde(default)]
    pub codex: AgentProgram,
    /// Allow Claude to use the machine's own login.
    #[serde(default)]
    pub machine_login: bool,
    /// Optional file of environment additions.
    pub env_file: Option<PathBuf>,
    /// File with MCP server entries.
    pub mcp_file: Option<PathBuf>,
    /// MCP entries to load.
    #[serde(default)]
    pub mcp_entries: Vec<String>,
}
