//! Check and cache Claude's local login with the machine environment.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use runner_core::protocol::machine_login::MachineLogin;
use tokio::sync::{Mutex, watch};
use tokio::time::timeout;

use crate::environment;
use crate::program::Program;

/// The latest login status and the lock that serializes its checks.
pub(crate) struct Status {
    current: watch::Sender<MachineLogin>,
    checks: Mutex<()>,
    env_file: Option<PathBuf>,
}

impl Status {
    /// Run the initial check before discovery returns the offer.
    pub(crate) async fn discover(
        program: &Program,
        directory: &Path,
        env_file: Option<PathBuf>,
    ) -> Self {
        let status = check(program, directory, env_file.as_deref()).await;
        Self {
            current: watch::Sender::new(status),
            checks: Mutex::new(()),
            env_file,
        }
    }

    /// Get the most recent completed check.
    pub(crate) fn current(&self) -> MachineLogin {
        self.current.borrow().clone()
    }

    /// Check again and publish the result before replying.
    pub(crate) async fn refresh(&self, program: &Program, directory: &Path) -> MachineLogin {
        let _check = self.checks.lock().await;
        let status = check(program, directory, self.env_file.as_deref()).await;
        self.current.send_replace(status.clone());
        status
    }
}

/// Keep machine settings and login variables from the host and its env file.
pub(crate) fn allowed(name: &OsStr) -> bool {
    !name.as_encoded_bytes().starts_with(b"AGENT_RUNNER_") && name != "CLAUDECODE"
}

async fn check(program: &Program, directory: &Path, env_file: Option<&Path>) -> MachineLogin {
    let status = timeout(
        Duration::from_secs(10),
        read_status(program, directory, env_file),
    )
    .await
    .ok()
    .flatten();
    status.unwrap_or_else(|| {
        tracing::warn!("[runner-agents/machine_login] could not check the machine login");
        MachineLogin::default()
    })
}

async fn read_status(
    program: &Program,
    directory: &Path,
    env_file: Option<&Path>,
) -> Option<MachineLogin> {
    let mut command = program.command();
    environment::configure_variables(&mut command, env_file, allowed)
        .await
        .ok()?;
    let output = command
        .args(["auth", "status", "--json"])
        .current_dir(directory)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .env("DISABLE_AUTOUPDATER", "1")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .kill_on_drop(true)
        .spawn()
        .ok()?
        .wait_with_output()
        .await
        .ok()?;
    parse_status(&output.stdout)
}

fn parse_status(stdout: &[u8]) -> Option<MachineLogin> {
    serde_json::from_slice(stdout).ok()
}

#[cfg(test)]
#[path = "_tests_/machine_login_tests.rs"]
mod tests;
