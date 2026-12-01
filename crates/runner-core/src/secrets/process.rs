//! Execute approved text in its own process scope with filtered pipes.

use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};

use async_trait::async_trait;
use runner_protocol::ids::SecretName;
use runner_protocol::sensitive::SensitiveString;
use tokio::process::{Child, Command};

use crate::filter::OutputFilter;

use super::capture::collect;
use super::config::AgentEnvironment;
use super::registry::Session;
use super::scope::Scope;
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
            .kill_on_drop(true);
        let (mut scope, mut child) = session.start_command(|| Scope::spawn(command))?;
        let stdout = child.stdout.take().ok_or(ToolError::RunFailed)?;
        let stderr = child.stderr.take().ok_or(ToolError::RunFailed)?;
        let completed = tokio::select! {
            biased;
            _ = session.ended() => None,
            result = async {
                tokio::try_join!(
                    wait(&mut scope, &mut child),
                    collect(stdout, filter),
                    collect(stderr, filter),
                )
            } => Some(result),
        };
        let Some(completed) = completed else {
            scope.finish().await?;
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

async fn wait(scope: &mut Scope, child: &mut Child) -> Result<ExitStatus, ToolError> {
    let status = tokio::select! {
        biased;
        _ = scope.watchdog_exited() => return Err(ToolError::RunFailed),
        status = child.wait() => status.or(Err(ToolError::RunFailed))?,
    };
    scope.finish().await?;
    Ok(status)
}
