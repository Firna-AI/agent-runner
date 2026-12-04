//! Command-line entry point for the agent runner.

mod connection;
#[cfg(feature = "live")]
mod measure;
mod update;

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
#[cfg(feature = "live")]
use std::time::Instant;

use clap::{Parser, Subcommand};
use runner_cli::{Composition, git_credential, release, serve_mcp, shutdown_signal};
use runner_core::{Error, HelperCommands, OutputFilter, Runner, Settings};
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
        Command::Mcp => exit(runtime.block_on(serve_mcp())),
        Command::GitCredential { operation } => exit(runtime.block_on(git_credential(&operation))),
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
    let shutdown = shutdown_signal()?;
    let release = release();
    let filter = Arc::new(OutputFilter::default());
    #[cfg(target_os = "linux")]
    let (settings, updater) = {
        let mut settings = settings;
        let updater = update::configure(&mut settings, release.clone(), path)?;
        (settings, updater)
    };
    let connector = Arc::new(ConfiguredConnector::new(
        settings.connection.clone(),
        filter.clone(),
    )?);
    let program = env::current_exe().or(Err(Error::Settings("MCP executable")))?;
    let composition = Composition::new(settings, connector, HelperCommands::new(program))
        .with_filter(filter)
        .with_release(release);
    #[cfg(target_os = "linux")]
    let composition = match updater {
        Some(updater) => composition.with_updater(updater),
        None => composition,
    };
    Box::new(composition).run(shutdown).await
}
