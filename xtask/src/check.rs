//! The ordered workspace gate.

use std::path::Path;

use crate::command::{self, CommandRunner, OutputMode};
use crate::error::Result;
use crate::{file_length, smoke};

const CARGO_CHECKS: &[(&[&str], OutputMode)] = &[
    (
        &["metadata", "--locked", "--format-version", "1"],
        OutputMode::Capture,
    ),
    (&["fmt", "--all", "--", "--check"], OutputMode::Inherit),
    (
        &[
            "clippy",
            "--locked",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--",
            "-D",
            "warnings",
        ],
        OutputMode::Inherit,
    ),
    (
        &["test", "--locked", "--workspace", "--all-features"],
        OutputMode::Inherit,
    ),
];

/// Run all workspace checks and stop at the first failure.
pub(crate) fn run(root: &Path, runner: &dyn CommandRunner) -> Result<()> {
    for &(args, output_mode) in CARGO_CHECKS {
        println!("Running cargo {}", args.join(" "));
        command::run(root, runner, "cargo", args, output_mode)?;
    }
    file_length::run(root, true, runner)?;
    smoke::run(root, runner)
}

#[cfg(test)]
#[path = "_tests_/check_tests.rs"]
mod check_tests;
