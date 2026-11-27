//! Check the runner and sidecar binaries without credentials.

use std::path::Path;

use crate::command::{self, CommandRunner, OutputMode};
use crate::error::{Error, Result};

const BINARIES: &[(&str, &str)] = &[
    ("runner-cli", "agent-runner"),
    ("runner-sidecar", "agent-runner-sidecar"),
];

/// Build both binaries and verify the version that each binary reports.
pub(crate) fn run(root: &Path, runner: &dyn CommandRunner) -> Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    for &(package, binary) in BINARIES {
        println!("Checking {binary} --version");
        let output = command::run(
            root,
            runner,
            "cargo",
            &[
                "run",
                "--locked",
                "-p",
                package,
                "--bin",
                binary,
                "--",
                "--version",
            ],
            OutputMode::Capture,
        )?;
        let expected = format!("{binary} {version}");
        if output.strip_suffix(b"\n") != Some(expected.as_bytes()) {
            return Err(Error::UnexpectedVersion { binary, version });
        }
        println!("{expected}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "_tests_/smoke_tests.rs"]
mod smoke_tests;
