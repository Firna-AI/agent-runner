//! Entry point for the agent runner credential sidecar.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use runner_sidecar::Gateway;
use runner_sidecar::error::Error;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tracing::level_filters::LevelFilter;

#[derive(Parser)]
#[command(
    name = "agent-runner-sidecar",
    version,
    about = "Serve the credential gateway"
)]
struct Cli {
    /// Path to the sidecar's private TOML settings.
    #[arg(long)]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), Error> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(LevelFilter::WARN)
        .without_time()
        .init();
    let gateway = Gateway::load(&cli.config).await?;
    let address = gateway.listen().ok_or(Error::Listener)?;
    let listener = TcpListener::bind(address).await.or(Err(Error::Listener))?;
    let mut interrupt = signal(SignalKind::interrupt()).or(Err(Error::Listener))?;
    let mut terminate = signal(SignalKind::terminate()).or(Err(Error::Listener))?;
    gateway
        .serve(listener, async move {
            tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
        })
        .await
}
