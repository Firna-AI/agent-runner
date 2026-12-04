//! Compose Linux release updates and expose the check and apply commands.

#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::process::Command;
#[cfg(target_os = "linux")]
use std::sync::Arc;

use clap::{Args, Subcommand};
#[cfg(target_os = "linux")]
use runner_cli::release;
#[cfg(target_os = "linux")]
use runner_core::protocol::handshake::Release;
#[cfg(target_os = "linux")]
use runner_core::{Settings, Updater};
use runner_update::Error;
#[cfg(target_os = "linux")]
use runner_update::{ApplyMode, ApplyStatus, CheckStatus, ReleaseUpdater};

#[cfg(target_os = "linux")]
use crate::load_settings;

#[derive(Args)]
pub(crate) struct UpdateArgs {
    #[command(subcommand)]
    operation: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Check the feed and stage a newer signed release.
    Check {
        /// Path to the runner's TOML settings file.
        #[arg(long)]
        config: PathBuf,
    },
    /// Apply a staged release or restore the previous release after a failed start.
    Apply {
        /// Prepare a supervised startup attempt.
        #[arg(long)]
        startup: bool,
        /// Path to the runner's TOML settings file.
        #[arg(long)]
        config: PathBuf,
    },
}

#[cfg(target_os = "linux")]
pub(crate) fn configure(
    settings: &mut Settings,
    release: Release,
    config: PathBuf,
) -> Result<Option<Arc<dyn Updater>>, runner_core::Error> {
    if settings.agents.claude.path.is_none() || settings.agents.codex.path.is_none() {
        let (claude, codex) = ReleaseUpdater::bundled_programs(&settings.update, &release)
            .or(Err(runner_core::Error::Settings("update.root")))?;
        settings.agents.claude.path = settings.agents.claude.path.take().or(claude);
        settings.agents.codex.path = settings.agents.codex.path.take().or(codex);
    }
    Ok(
        ReleaseUpdater::configured(&settings.update, release, config)
            .or(Err(runner_core::Error::Settings("update")))?
            .map(|updater| -> Arc<dyn Updater> { Arc::new(updater) }),
    )
}

#[cfg(target_os = "linux")]
pub(crate) async fn execute(args: UpdateArgs) -> Result<(), Error> {
    let (config, apply) = match args.operation {
        Operation::Check { config } => (config, None),
        Operation::Apply { config, startup } => (
            config,
            Some(if startup {
                ApplyMode::Startup
            } else {
                ApplyMode::Manual
            }),
        ),
    };
    let settings = load_settings(&config).await.or(Err(Error::Configuration))?;
    let Some(updater) = ReleaseUpdater::configured(&settings.update, release(), config.clone())?
        .filter(Updater::available)
    else {
        if apply == Some(ApplyMode::Startup) {
            eprintln!("{}", Error::Disabled);
            return Ok(());
        }
        return Err(Error::Disabled);
    };
    if let Some(mode) = apply {
        let status = updater.apply(mode).await?;
        match status {
            ApplyStatus::Activated => println!("Activated the staged release."),
            ApplyStatus::Unchanged => println!("Keeping the current release."),
            ApplyStatus::KeptCurrent(error) => warn_kept_current(error),
            ApplyStatus::RolledBack => println!("Restored the previous release."),
            ApplyStatus::UseCurrent(executable) => {
                match apply_with_current(executable, config, mode) {
                    Err(error) if mode == ApplyMode::Startup => warn_kept_current(error),
                    result => return result,
                }
            }
        }
    } else {
        match updater.check_now().await? {
            CheckStatus::Current => println!("The current release is up to date."),
            CheckStatus::Staged => println!("Staged a verified release."),
            CheckStatus::AwaitingWelcome => {
                println!("Waiting for the backend to confirm its supported protocol versions.")
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn warn_kept_current(error: Error) {
    eprintln!("{error}. Keeping the current release.");
}

#[cfg(target_os = "linux")]
fn apply_with_current(executable: PathBuf, config: PathBuf, mode: ApplyMode) -> Result<(), Error> {
    let running = std::env::current_exe().or(Err(Error::Process))?;
    if executable.canonicalize().or(Err(Error::Process))? == running {
        return Err(Error::Build);
    }
    let mut command = Command::new(executable);
    command.args(["update", "apply"]);
    if mode == ApplyMode::Startup {
        command.arg("--startup");
    }
    let _error = command.arg("--config").arg(config).exec();
    Err(Error::Process)
}

#[cfg(not(target_os = "linux"))]
pub(crate) async fn execute(args: UpdateArgs) -> Result<(), Error> {
    let (Operation::Check { config } | Operation::Apply { config, .. }) = args.operation;
    let _ = config;
    Err(Error::Disabled)
}
