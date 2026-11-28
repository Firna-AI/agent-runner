//! Invoke the install owner only for activation and preserve the runner PID on swap.

use std::convert::Infallible;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use runner_core::async_trait;
use rustix::process::geteuid;

use crate::Error;

#[async_trait]
pub(super) trait ReleaseProcess: Send + Sync {
    async fn apply(&self, launcher: &Path, owner: u32) -> Result<(), Error>;
    fn replace(&self, executable: &Path) -> Result<Infallible, Error>;
}

pub(super) struct SystemProcess(pub(super) PathBuf);

#[async_trait]
impl ReleaseProcess for SystemProcess {
    async fn apply(&self, launcher: &Path, owner: u32) -> Result<(), Error> {
        let mut command = if owner == geteuid().as_raw() {
            tokio::process::Command::new(launcher)
        } else {
            let mut command = tokio::process::Command::new("/usr/bin/sudo");
            command
                .args(["-n", "-u", &format!("#{owner}"), "--"])
                .arg(launcher);
            command
        };
        let status = command
            .args(["update", "apply", "--startup", "--config"])
            .arg(&self.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .or(Err(Error::Process))?;
        if !status.success() {
            return Err(Error::Process);
        }
        Ok(())
    }

    fn replace(&self, executable: &Path) -> Result<Infallible, Error> {
        let _error = Command::new(executable)
            .args(["run", "--config"])
            .arg(&self.0)
            .exec();
        Err(Error::Process)
    }
}
