//! Gate order and failure handling.

use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{ExitStatus, Output};

use unimock::{MockFn, Unimock, matching};

use crate::command::{CommandRunnerMock, OutputMode};
use crate::error::Error;

use super::run;

#[test]
fn runs_cargo_checks_in_order_and_stops_when_tests_fail() {
    let success = || {
        Ok(Output {
            status: ExitStatus::default(),
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    };
    let runner = Unimock::new((
        CommandRunnerMock::execute
            .next_call(matching!(
                _,
                "cargo",
                ["metadata", "--locked", "--format-version", "1"],
                OutputMode::Capture
            ))
            .returns(success()),
        CommandRunnerMock::execute
            .next_call(matching!(
                _,
                "cargo",
                ["fmt", "--all", "--", "--check"],
                OutputMode::Inherit
            ))
            .returns(success()),
        CommandRunnerMock::execute
            .next_call(matching!(
                _,
                "cargo",
                [
                    "clippy",
                    "--locked",
                    "--workspace",
                    "--all-targets",
                    "--all-features",
                    "--",
                    "-D",
                    "warnings",
                ],
                OutputMode::Inherit
            ))
            .returns(success()),
        CommandRunnerMock::execute
            .next_call(matching!(
                _,
                "cargo",
                ["test", "--locked", "--workspace", "--all-features"],
                OutputMode::Inherit
            ))
            .returns(Ok(Output {
                status: ExitStatus::from_raw(1 << 8),
                stdout: Vec::new(),
                stderr: Vec::new(),
            })),
    ));

    let error = run(Path::new("workspace"), &runner).unwrap_err();

    assert!(matches!(error, Error::CommandFailed { command, status }
        if command == "cargo test --locked --workspace --all-features" && status.code() == Some(1)));
}
