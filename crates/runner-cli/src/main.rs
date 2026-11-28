//! Command-line entry point for the agent runner.

mod connection;
mod git_credential;
mod update;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use runner_agents::Driver;
use runner_core::protocol::handshake::Release;
use runner_core::{Error, FileDisk, Runner, Runtime, Services, Settings, Shutdown};
use runner_stats::SystemStats;
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::filter::LevelFilter;

use crate::connection::ConfiguredConnector;
use crate::update::UpdateArgs;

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
    /// Supply the current turn's GitHub credential.
    GitCredential {
        /// Git helper operation or `token` for the GitHub CLI.
        operation: String,
    },
    /// Check for or apply a signed release.
    Update(UpdateArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    else {
        eprintln!("[runner-cli] could not start the async runtime");
        return ExitCode::FAILURE;
    };
    let exit = match cli.command {
        Command::Run { settings } => exit(runtime.block_on(run(settings))),
        Command::GitCredential { operation } => {
            exit(runtime.block_on(git_credential::run(&operation)))
        }
        Command::Update(args) => exit(runtime.block_on(update::execute(args))),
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
    let shutdown = shutdown()?;
    let git_credentials = runner_sidecar::git::client::Client::new()
        .ok()
        .map(|client| Arc::new(git_credential::Gateway(client)) as _);
    let services = Services {
        git_credentials,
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
        driver: Arc::new(
            Driver::discover(&settings)
                .await
                .or(Err(Error::Settings("agents")))?,
        ),
        ..services
    };
    let runner: Box<dyn Runner> = Box::new(Runtime::new(
        settings,
        release,
        Arc::new(disk),
        Arc::new(connector),
        services,
    )?);
    runner.run(shutdown).await
}

pub(crate) fn release() -> Release {
    let features = [
        ("boat", cfg!(feature = "boat")),
        ("org-skills", cfg!(feature = "org-skills")),
    ];
    Release {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        target: env!("RUNNER_BUILD_TARGET").to_owned(),
        features: features
            .into_iter()
            .filter(|(_, enabled)| *enabled)
            .map(|(name, _)| name.to_owned())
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
