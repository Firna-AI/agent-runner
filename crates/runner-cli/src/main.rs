//! Command-line entry point for the agent runner.

mod connection;
mod git_credential;
#[cfg(feature = "live")]
mod measure;
mod revoke_turn;
mod update;

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
#[cfg(feature = "live")]
use std::time::Instant;

use clap::{Parser, Subcommand};
use runner_agents::Driver;
use runner_core::protocol::handshake::Release;
use runner_core::{
    Error, FileDisk, McpServer, Runner, Runtime, Services, Settings, Shutdown, StdioMcp,
};
use runner_files::Files;
use runner_stats::SystemStats;
use tokio::io::{BufReader, stdin, stdout};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::filter::LevelFilter;

use crate::connection::ConfiguredConnector;
#[cfg(feature = "live")]
use crate::measure::MeasureArgs;
use crate::update::UpdateArgs;

const RESTART_REQUIRED: u8 = 75;

#[derive(Parser)]
#[command(
    name = "agent-runner",
    version,
    about = "Run agent turns against a backend"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the configured runner with the installed agent programs.
    Run {
        /// Path to the runner's TOML settings file.
        #[arg(long = "config")]
        settings: PathBuf,
    },
    /// Serve approved secret runs and backend tools over standard input and output.
    Mcp,
    /// Supply the current turn's GitHub credential.
    GitCredential {
        /// Git helper operation or `token` for the GitHub CLI.
        operation: String,
    },
    /// Check for or apply a signed release.
    Update(UpdateArgs),
    /// Measure the first agent reply after a host resume.
    #[cfg(feature = "live")]
    Measure(MeasureArgs),
}

fn main() -> ExitCode {
    #[cfg(feature = "live")]
    let started = Instant::now();
    let cli = Cli::parse();
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    else {
        eprintln!("[runner-cli] could not start the async runtime");
        return ExitCode::FAILURE;
    };
    let exit = match cli.command {
        Command::Run { settings } => match runtime.block_on(run(settings)) {
            Err(Error::RestartRequired) => ExitCode::from(RESTART_REQUIRED),
            result => exit(result),
        },
        Command::Mcp => exit(runtime.block_on(mcp())),
        Command::GitCredential { operation } => {
            exit(runtime.block_on(git_credential::run(&operation)))
        }
        Command::Update(args) => exit(runtime.block_on(update::execute(args))),
        #[cfg(feature = "live")]
        Command::Measure(args) => exit(runtime.block_on(measure::execute(args, started))),
    };
    runtime.shutdown_background();
    exit
}

fn exit(result: Result<(), impl std::fmt::Display>) -> ExitCode {
    if let Err(error) = result {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

pub(crate) async fn load_settings(path: &Path) -> Result<Settings, Error> {
    let source = tokio::fs::read_to_string(path)
        .await
        .or(Err(Error::Settings("file")))?;
    let settings: Settings = toml::from_str(&source).or(Err(Error::Settings("TOML")))?;
    Ok(settings)
}

async fn run(path: PathBuf) -> Result<(), Error> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(LevelFilter::WARN)
        .without_time()
        .init();
    let settings = load_settings(&path).await?;
    settings.validate()?;
    if Driver::has_login_environment(&settings.agents).await {
        eprintln!(
            "[runner-cli] warning: GitHub or provider login variables are set in the runner environment or agents.env_file"
        );
    }
    let shutdown = shutdown()?;
    let git_credentials = runner_sidecar::git::client::Client::new()
        .ok()
        .map(|client| Arc::new(git_credential::Gateway(client)) as _);
    let services = Services {
        git_credentials,
        turn_revoker: Some(Arc::new(revoke_turn::Gateway(
            runner_sidecar::revocation::Client::new()
                .or(Err(Error::Settings("revocation client")))?,
        ))),
        stats: Arc::new(SystemStats::default()),
        ..Services::default()
    };
    let release = release();
    #[cfg(target_os = "linux")]
    let (settings, services) = {
        let mut settings = settings;
        let mut services = services;
        update::configure(&mut settings, release.clone(), path, &mut services)?;
        (settings, services)
    };
    let connector = ConfiguredConnector::new(settings.connection.clone(), services.filter.clone())?;
    let disk = FileDisk::open(settings.runner.state_file.clone()).await?;
    let services = Services {
        files: Arc::new(Files::new(&settings)),
        driver: Arc::new(
            Driver::discover(&settings)
                .await
                .or(Err(Error::Settings("agents")))?,
        ),
        ..services
    };
    let program = env::current_exe().or(Err(Error::Settings("MCP executable")))?;
    let runner = Runtime::new(
        settings,
        release,
        Arc::new(disk),
        Arc::new(connector),
        services,
    )?
    .with_mcp_program(program);
    let runner: Box<dyn Runner> = Box::new(runner);
    runner.run(shutdown).await
}

async fn mcp() -> Result<(), Error> {
    let server = StdioMcp::from_env()?;
    let server: &dyn McpServer = &server;
    Ok(server
        .serve(&mut BufReader::new(stdin()), &mut stdout())
        .await?)
}

pub(crate) fn release() -> Release {
    Release {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        target: env!("RUNNER_BUILD_TARGET").to_owned(),
        features: env!("RUNNER_BUILD_FEATURES")
            .split_terminator(',')
            .map(str::to_owned)
            .collect(),
    }
}

fn shutdown() -> Result<Shutdown, Error> {
    let mut interrupt = signal(SignalKind::interrupt()).or(Err(Error::Task))?;
    let mut terminate = signal(SignalKind::terminate()).or(Err(Error::Task))?;
    Ok(Box::pin(async move {
        tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
    }))
}
