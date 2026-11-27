//! Command-line parsing for workspace automation.

use clap::{Parser, Subcommand};

/// Workspace automation arguments.
#[derive(Parser)]
#[command(about = "Agent runner workspace automation")]
pub(crate) struct Cli {
    /// The task to run.
    #[command(subcommand)]
    pub(crate) task: Task,
}

/// Commands available through `cargo xtask`.
#[derive(Subcommand)]
pub(crate) enum Task {
    /// Run the complete workspace gate.
    Check,
    /// Enforce the Rust file-length cap.
    RustFileLengthLint {
        /// Check every Rust file under crates/ and xtask/.
        #[arg(long)]
        all: bool,
    },
    /// Build both binaries and check their versions.
    SmokeTest,
}
