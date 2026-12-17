//! Newline-delimited provider traffic and shutdown of the process group.

use std::io::ErrorKind;
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::sync::Arc;

use runner_core::AgentError;
use runner_core::protocol::json::repair_lone_surrogates;
use rustix::process::Pid;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tempfile::TempDir;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout, Command};

use crate::agent_processes::AgentProcesses;
use crate::process_lifecycle::ProcessGuard;
use crate::process_platform::UnixProcess;
use crate::storage::Storage;

/// Own the provider pipes and the cleanup guard for the agent process.
pub(crate) struct Process {
    guard: ProcessGuard,
    /// The newline-delimited provider stream.
    pub(crate) pipe: Pipe,
}

/// The agent's asynchronous stdin and stdout.
pub(crate) struct Pipe {
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

/// Failure to send a JSON line to the agent.
pub(crate) enum SendError {
    /// The agent's input pipe has closed.
    BrokenPipe,
    /// The message could not be encoded or written.
    Failed,
}

impl Process {
    /// Start a process whose leader can only be reaped through its guard.
    pub(crate) fn spawn(
        command: Command,
        directory: TempDir,
        storage: Arc<Storage>,
        processes: &AgentProcesses,
    ) -> Result<Self, AgentError> {
        let (mut child, guard) = processes.register(|| {
            let child = command
                .into_std()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
                .or(Err(AgentError::Failed))?;
            let platform = UnixProcess::new(Pid::from_child(&child), directory, storage);
            Ok((child, Box::new(platform)))
        })?;
        let input = child.stdin.take().ok_or(AgentError::Failed)?;
        let output = child.stdout.take().ok_or(AgentError::Failed)?;
        let input = ChildStdin::from_std(input).or(Err(AgentError::Failed))?;
        let output = ChildStdout::from_std(output).or(Err(AgentError::Failed))?;
        Ok(Self {
            guard,
            pipe: Pipe {
                input,
                output: BufReader::new(output).lines(),
            },
        })
    }

    /// Close the group and wait for private process cleanup.
    pub(crate) async fn close(&mut self) {
        self.guard.close().await;
    }
}

impl Pipe {
    /// Send a JSON value followed by a newline.
    pub(crate) async fn send(&mut self, value: &impl Serialize) -> Result<(), SendError> {
        let mut bytes = serde_json::to_vec(value).or(Err(SendError::Failed))?;
        bytes.push(b'\n');
        match self.input.write_all(&bytes).await {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => Err(SendError::BrokenPipe),
            result => result.or(Err(SendError::Failed)),
        }
    }

    /// Read the next nonempty JSON line from the provider.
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
