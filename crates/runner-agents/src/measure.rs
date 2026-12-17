//! Open one isolated provider session for a developer's first-start sample.

use std::io::{PipeWriter, Write, pipe};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;

use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::ids::MessageId;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::{Agent, AgentChoice, UserMessage};
use runner_core::{AgentError, AgentInput, AgentSession};
use rustix::io::{FdFlags, fcntl_dupfd_cloexec, fcntl_setfd};
use tokio::process::Command;

use crate::agent_processes::AgentProcesses;
use crate::driver::{CLAUDE_VERSION, CODEX_VERSION};
use crate::opening::Opening;
use crate::program::{Program, Versions};
use crate::storage::Storage;
use crate::{claude, codex};

/// Start the pinned program with one prompt and a native developer login.
/// The session uses an empty temporary workspace and connects to the provider directly.
pub async fn start_measurement(
    executable: PathBuf,
    choice: AgentChoice,
    kind: LoginKind,
    login: SensitiveString,
) -> Result<Box<dyn AgentSession>, AgentError> {
    let agent = choice.agent;
    let version = match (agent, kind) {
        (Agent::Claude, _) => CLAUDE_VERSION,
        (Agent::Codex, LoginKind::ApiKey) => CODEX_VERSION,
        (Agent::Codex, LoginKind::Token) => return Err(AgentError::Unavailable),
    };
    let program = Program::probe(agent, Some(&executable), version, Versions::Pin)
        .await
        .ok_or(AgentError::Unavailable)?;
    let storage = Arc::new(Storage::ephemeral()?);
    let directory = storage.home("work")?;
    let processes = AgentProcesses::default();
    let opening = Opening {
        choice,
        initial: AgentInput {
            message: Some(UserMessage {
                id: MessageId::new("measure").or(Err(AgentError::Failed))?,
                text: "Reply with only the word ready.".into(),
            }),
            ..AgentInput::default()
        },
        instructions: None,
        conversation: None,
    };
    match agent {
        Agent::Claude => {
            claude::start_measurement(
                &program, &directory, storage, &processes, opening, kind, login,
            )
            .await
        }
        Agent::Codex => {
            codex::start_measurement(&program, &directory, storage, &processes, opening, login)
                .await
        }
    }
}

pub(crate) fn login_pipe(command: &mut Command, variable: &str) -> Result<PipeWriter, AgentError> {
    let (reader, writer) = pipe().or(Err(AgentError::Failed))?;
    let reader = fcntl_dupfd_cloexec(reader, 3).or(Err(AgentError::Failed))?;
    command.env(variable, reader.as_raw_fd().to_string());
    // SAFETY: The closure only changes a descriptor flag with async-signal-safe fcntl.
    unsafe {
        command.pre_exec(move || {
            fcntl_setfd(&reader, FdFlags::empty())?;
            Ok(())
        });
    }
    Ok(writer)
}

pub(crate) async fn write_login(
    mut pipe: PipeWriter,
    login: SensitiveString,
) -> Result<(), AgentError> {
    tokio::task::spawn_blocking(move || {
        pipe.write_all(login.expose().as_bytes())?;
        pipe.write_all(b"\n")
    })
    .await
    .or(Err(AgentError::Failed))?
    .or(Err(AgentError::Failed))
}
