//! Print one first-text timing sample from a fresh session after a host resume.

use std::io::{IsTerminal, Write, stdout};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clap::builder::NonEmptyStringValueParser;
use clap::{Args, ValueEnum};
use runner_cli::shutdown_signal;
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::{Agent, AgentChoice, Effort};
use runner_core::{AgentError, AgentEvent, AgentSession, ReplyOutput};
use serde_json::json;
use thiserror::Error;
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, stdin};
use tokio::time::timeout_at;

use crate::load_settings;

const MAX_LOGIN_BYTES: u64 = 16 * 1024;
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Args)]
pub(crate) struct MeasureArgs {
    /// Settings file with the pinned program's path.
    #[arg(long)]
    config: PathBuf,
    /// Agent to start.
    #[arg(long)]
    agent: MeasureAgent,
    /// Model for the sample.
    #[arg(long, value_parser = NonEmptyStringValueParser::new())]
    model: String,
    /// Label for this host resume.
    #[arg(long, value_parser = NonEmptyStringValueParser::new())]
    resume_id: String,
    /// Where the program is installed.
    #[arg(long)]
    placement: Placement,
    /// Credential kind. Codex accepts an API key.
    #[arg(long, default_value = "api-key")]
    login_kind: MeasureLogin,
    /// Read the login from this file. Omit it to read piped standard input.
    #[arg(long)]
    login_file: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum MeasureAgent {
    Claude,
    Codex,
}

#[derive(Clone, Copy, ValueEnum)]
enum MeasureLogin {
    ApiKey,
    Token,
}

#[derive(Clone, Copy, ValueEnum)]
enum Placement {
    Home,
    System,
}

#[derive(Debug, Error)]
pub(crate) enum Error {
    #[error("[runner-cli/measure] could not read the agent settings")]
    Settings,
    #[error("[runner-cli/measure] the selected program needs a configured path")]
    Program,
    #[error("[runner-cli/measure] supply one login through a file or piped standard input")]
    Login,
    #[error("[runner-cli/measure] Codex measurement requires an API key")]
    LoginKind,
    #[error("[runner-cli/measure] the agent session failed")]
    Agent(#[from] AgentError),
    #[error("[runner-cli/measure] the agent did not finish a reply with text")]
    Reply,
    #[error("[runner-cli/measure] the measurement timed out")]
    Timeout,
    #[error("[runner-cli/measure] the measurement was interrupted")]
    Interrupted,
    #[error("[runner-cli/measure] could not set up shutdown signals")]
    Signals,
    #[error("[runner-cli/measure] could not write the measurement")]
    Output,
}

pub(crate) async fn execute(args: MeasureArgs, started: Instant) -> Result<(), Error> {
    let agent = match args.agent {
        MeasureAgent::Claude => Agent::Claude,
        MeasureAgent::Codex => Agent::Codex,
    };
    let kind = match args.login_kind {
        MeasureLogin::ApiKey => LoginKind::ApiKey,
        MeasureLogin::Token if agent == Agent::Claude => LoginKind::Token,
        MeasureLogin::Token => return Err(Error::LoginKind),
    };
    let deadline = tokio::time::Instant::from_std(started + SAMPLE_TIMEOUT);
    let mut stopping = shutdown_signal().or(Err(Error::Signals))?;
    let start = async {
        let settings = load_settings(&args.config).await.or(Err(Error::Settings))?;
        let program = match agent {
            Agent::Claude => settings.agents.claude.path,
            Agent::Codex => settings.agents.codex.path,
        }
        .ok_or(Error::Program)?;
        let login = read_login(args.login_file.as_deref()).await?;
        let choice = AgentChoice {
            agent,
            model: args.model.clone(),
            effort: Effort::Low,
            fast: false,
        };
        Ok::<_, Error>(runner_agents::start_measurement(program, choice, kind, login).await?)
    };
    let session = tokio::select! {
        result = timeout_at(deadline, start) => result.or(Err(Error::Timeout))??,
        _ = &mut stopping => return Err(Error::Interrupted),
    };
    let result = tokio::select! {
        result = timeout_at(deadline, sample(session.as_ref(), started)) => {
            result.unwrap_or(Err(Error::Timeout))
        }
        _ = &mut stopping => Err(Error::Interrupted),
    };
    session.close().await;
    let timing = result?;
    let placement = match args.placement {
        Placement::Home => "home",
        Placement::System => "system",
    };
    let row = json!({
        "environment": "operator-resumed-sandbox",
        "placement": placement,
        "resumeId": args.resume_id,
        "agent": agent,
        "model": args.model,
        "firstProviderEventMs": timing.first_event_ms,
        "firstTextMs": timing.first_text_ms,
        "totalMs": timing.total_ms,
    });
    let mut output = stdout().lock();
    writeln!(output, "{row}")
        .and_then(|()| output.flush())
        .or(Err(Error::Output))
}

async fn read_login(path: Option<&Path>) -> Result<SensitiveString, Error> {
    let source: Box<dyn AsyncRead + Unpin> = match path {
        Some(path) => Box::new(File::open(path).await.or(Err(Error::Login))?),
        None if !std::io::stdin().is_terminal() => Box::new(stdin()),
        None => return Err(Error::Login),
    };
    let mut login = String::new();
    source
        .take(MAX_LOGIN_BYTES + 1)
        .read_to_string(&mut login)
        .await
        .or(Err(Error::Login))?;
    if login.len() as u64 > MAX_LOGIN_BYTES {
        return Err(Error::Login);
    }
    let login = login.trim();
    if login.is_empty()
        || login
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(Error::Login);
    }
    Ok(SensitiveString::new(login))
}

struct Timing {
    first_event_ms: f64,
    first_text_ms: f64,
    total_ms: f64,
}

async fn sample(session: &dyn AgentSession, started: Instant) -> Result<Timing, Error> {
    let mut first_event_ms = None;
    let mut first_text_ms = None;
    while let Some(event) = session.next().await? {
        let elapsed = started.elapsed().as_secs_f64() * 1_000.0;
        let first_event = *first_event_ms.get_or_insert(elapsed);
        match event {
            AgentEvent::Output(
                ReplyOutput::Delta { text, .. } | ReplyOutput::Completed { text, .. },
            ) if !text.is_empty() => {
                first_text_ms.get_or_insert(elapsed);
            }
            AgentEvent::Idle => {
                return Ok(Timing {
                    first_event_ms: first_event,
                    first_text_ms: first_text_ms.ok_or(Error::Reply)?,
                    total_ms: elapsed,
                });
            }
            AgentEvent::Finished(_) => break,
            _ => {}
        }
    }
    Err(Error::Reply)
}
