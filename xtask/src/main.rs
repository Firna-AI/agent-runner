//! Workspace automation binary.

mod check;
mod cli;
mod command;
mod error;
mod file_length;
mod smoke;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, Task};
use crate::command::ProcessRunner;
use crate::error::{Error, Result};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or(Error::MissingManifestDir)?);
    let Some(root) = manifest_dir.parent() else {
        return Err(Error::MissingWorkspaceParent { manifest_dir });
    };
    let runner = ProcessRunner;

    match cli.task {
        Task::Check => check::run(root, &runner),
        Task::RustFileLengthLint { all } => file_length::run(root, all, &runner),
        Task::SmokeTest => smoke::run(root, &runner),
    }
}
