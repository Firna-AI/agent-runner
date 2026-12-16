//! Version-gated agent program discovery and launch.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::turns::Agent;
use tokio::process::Command;
use tokio::time::timeout;

use crate::environment;

pub(crate) struct Program {
    path: PathBuf,
    offer: AgentOffer,
}

impl Program {
    pub(crate) async fn probe(agent: Agent, path: Option<&PathBuf>, pin: &str) -> Option<Self> {
        let path = tokio::fs::canonicalize(path?).await.ok()?;
        let mut command = Command::new(&path);
        environment::inherit(&mut command);
        let result = timeout(
            Duration::from_secs(5),
            command
                .arg("--version")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        let version = std::str::from_utf8(&result.stdout).ok()?;
        let version = match agent {
            Agent::Claude => version.split_whitespace().next(),
            Agent::Codex => version.strip_prefix("codex-cli ").map(str::trim),
        };
        if !result.status.success() || version != Some(pin) {
            return None;
        }
        Some(Self {
            path,
            offer: AgentOffer {
                agent,
                version: pin.to_owned(),
                login_kinds: vec![LoginKind::Token, LoginKind::ApiKey],
                machine_login: None,
            },
        })
    }

    pub(crate) fn offer(&self) -> AgentOffer {
        self.offer.clone()
    }

    pub(crate) fn command(&self) -> Command {
        Command::new(&self.path)
    }
}
