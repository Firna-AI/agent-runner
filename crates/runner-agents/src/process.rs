//! Newline-delimited provider traffic and shutdown of the process group.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use runner_core::AgentError;
use runner_core::protocol::json::repair_lone_surrogates;
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tempfile::TempDir;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::{sleep, timeout};

use crate::storage::Storage;

#[cfg(test)]
#[path = "_tests_/process_tests.rs"]
mod process_tests;

pub(crate) struct Process {
    child: Child,
    group: Option<Pid>,
    pub(crate) pipe: Pipe,
    _directory: TempDir,
    _storage: Arc<Storage>,
}

pub(crate) struct Pipe {
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

impl Process {
    pub(crate) fn spawn(
        mut command: Command,
        directory: TempDir,
        storage: Arc<Storage>,
    ) -> Result<Self, AgentError> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .or(Err(AgentError::Failed))?;
        let group = child
            .id()
            .and_then(|value| i32::try_from(value).ok())
            .and_then(Pid::from_raw);
        let input = child.stdin.take().ok_or(AgentError::Failed)?;
        let output = child.stdout.take().ok_or(AgentError::Failed)?;
        Ok(Self {
            child,
            group,
            pipe: Pipe {
                input,
                output: BufReader::new(output).lines(),
            },
            _directory: directory,
            _storage: storage,
        })
    }

    pub(crate) async fn close(&mut self) {
        let Some(group) = self.group else {
            let _ = self.child.kill().await;
            return;
        };
        let _ = kill_process_group(group, Signal::TERM);
        let exited = async {
            let _ = self.child.wait().await;
            while test_kill_process_group(group).is_ok() {
                sleep(Duration::from_millis(25)).await;
            }
        };
        if timeout(Duration::from_secs(5), exited).await.is_err() {
            let _ = kill_process_group(group, Signal::KILL);
            let _ = self.child.wait().await;
        }
        self.group = None;
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(group) = self.group {
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
}

impl Pipe {
    pub(crate) async fn send(&mut self, value: &impl Serialize) -> Result<(), AgentError> {
        let mut bytes = serde_json::to_vec(value).or(Err(AgentError::Failed))?;
        bytes.push(b'\n');
        self.input
            .write_all(&bytes)
            .await
            .or(Err(AgentError::Failed))
    }

    pub(crate) async fn read<T: DeserializeOwned>(&mut self) -> Result<T, AgentError> {
        read_json_line(&mut self.output).await
    }
}

async fn read_json_line<T: DeserializeOwned>(
    output: &mut Lines<impl AsyncBufRead + Unpin>,
) -> Result<T, AgentError> {
    loop {
        let line = output
            .next_line()
            .await
            .or(Err(AgentError::Failed))?
            .ok_or(AgentError::Failed)?;
        if !line.trim().is_empty() {
            let repaired = repair_lone_surrogates(line.as_bytes());
            return serde_json::from_slice(&repaired).or(Err(AgentError::Failed));
        }
    }
}
