//! Execute the approved text in a fresh process group with filtered pipes.

use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::Stdio;

use async_trait::async_trait;
use runner_protocol::ids::SecretName;
use runner_protocol::sensitive::SensitiveString;
use rustix::process::{Pid, Signal, kill_process_group};
use tokio::process::Command;

use crate::filter::OutputFilter;

use super::capture::collect;
use super::config::AgentEnvironment;
use super::registry::Session;
use super::wire::{RunOutput, ToolError};

pub(super) struct ApprovedRun<'env> {
    pub(super) command: String,
    pub(super) directory: PathBuf,
    pub(super) environment: &'env AgentEnvironment,
    pub(super) values: BTreeMap<SecretName, SensitiveString>,
}

#[async_trait]
pub(super) trait CommandRunner: Send + Sync {
    async fn run(
        &self,
        request: ApprovedRun<'_>,
        filter: &OutputFilter,
        session: &Session,
    ) -> Result<RunOutput, ToolError>;
}

pub(super) struct Shell;

#[async_trait]
impl CommandRunner for Shell {
    async fn run(
        &self,
        request: ApprovedRun<'_>,
        filter: &OutputFilter,
        session: &Session,
    ) -> Result<RunOutput, ToolError> {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", &request.command])
            .current_dir(&request.directory)
            .env_clear()
            .envs(request.environment)
            .envs(
                request
                    .values
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.expose())),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = session.start_command(|| command.spawn().or(Err(ToolError::RunFailed)))?;
        let mut group = Group(child.id().and_then(|pid| Pid::from_raw(pid as i32)));
        let stdout = child.stdout.take().ok_or(ToolError::RunFailed)?;
        let stderr = child.stderr.take().ok_or(ToolError::RunFailed)?;
        let completed = tokio::select! {
            biased;
            _ = session.ended() => None,
            result = async {
                tokio::try_join!(
                    async {
                        let status = child.wait().await.or(Err(ToolError::RunFailed))?;
                        group.kill();
                        Ok(status)
                    },
                    collect(stdout, filter),
                    collect(stderr, filter),
                )
            } => Some(result),
        };
        let Some(completed) = completed else {
            group.kill();
            let _ = child.wait().await;
            return Err(ToolError::TurnEnded);
        };
        let (status, stdout, stderr) = completed?;
        let exit_code = status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or_default());
        Ok(RunOutput {
            exit_code,
            stdout: stdout.text,
            stderr: stderr.text,
            omitted_stdout_bytes: stdout.omitted,
            omitted_stderr_bytes: stderr.omitted,
        })
    }
}

struct Group(Option<Pid>);

impl Group {
    fn kill(&mut self) {
        if let Some(pid) = self.0.take() {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}
