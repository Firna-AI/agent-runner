//! Version-gated agent program discovery and launch.

#[cfg(test)]
#[path = "_tests_/program_tests.rs"]
mod program_tests;

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::turns::Agent;
use semver::Version;
use tokio::process::Command;
use tokio::time::timeout;

use crate::environment;

/// The supported versions for a program probe.
pub(crate) enum Versions {
    /// Accept only the pin.
    Pin,
    /// Also accept other versions at or above the pin for machine turns.
    PinOrLater,
}

/// A discovered program and its agent offer.
pub(crate) struct Program {
    path: PathBuf,
    offer: AgentOffer,
}

impl Program {
    /// Probe the configured executable and offer it if its version is supported.
    pub(crate) async fn probe(
        agent: Agent,
        path: Option<&PathBuf>,
        pin: &str,
        versions: Versions,
    ) -> Option<Self> {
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
        }?;
        if !result.status.success() {
            return None;
        }
        let login_kinds = login_kinds(version, pin, versions)?;
        Some(Self {
            path,
            offer: AgentOffer {
                agent,
                version: version.to_owned(),
                login_kinds,
                machine_login: None,
            },
        })
    }

    /// Return the program's version and supported login kinds.
    pub(crate) fn offer(&self) -> &AgentOffer {
        &self.offer
    }

    /// Build a command for the probed executable.
    pub(crate) fn command(&self) -> Command {
        Command::new(&self.path)
    }
}

fn login_kinds(version: &str, pin: &str, versions: Versions) -> Option<Vec<LoginKind>> {
    if version == pin {
        return Some(vec![LoginKind::Token, LoginKind::ApiKey]);
    }
    match versions {
        Versions::Pin => None,
        Versions::PinOrLater => {
            let version = Version::parse(version).ok()?;
            let pin = Version::parse(pin).ok()?;
            version.cmp_precedence(&pin).is_ge().then(Vec::new)
        }
    }
}
