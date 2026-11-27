//! Smoke test command and result coverage.

use std::path::Path;
use std::process::{ExitStatus, Output};

use unimock::{MockFn, Unimock, matching};

use crate::command::{CommandRunnerMock, OutputMode};
use crate::error::Error;

use super::run;

#[test]
fn checks_versions_of_both_binaries() {
    let runner = Unimock::new((
        CommandRunnerMock::execute
            .some_call(matching!(
                _,
                "cargo",
                [
                    "run",
                    "--locked",
                    "-p",
                    "runner-cli",
                    "--bin",
                    "agent-runner",
                    "--",
                    "--version"
                ],
                OutputMode::Capture
            ))
            .returns(Ok(output(concat!(
                "agent-runner ",
                env!("CARGO_PKG_VERSION"),
                "\n"
            )))),
        CommandRunnerMock::execute
            .some_call(matching!(
                _,
                "cargo",
                [
                    "run",
                    "--locked",
                    "-p",
                    "runner-sidecar",
                    "--bin",
                    "agent-runner-sidecar",
                    "--",
                    "--version",
                ],
                OutputMode::Capture
            ))
            .returns(Ok(output(concat!(
                "agent-runner-sidecar ",
                env!("CARGO_PKG_VERSION"),
                "\n"
            )))),
    ));

    run(Path::new("workspace"), &runner).unwrap();
}

#[test]
fn rejects_wrong_version_even_with_zero_exit_status() {
    let runner = Unimock::new(
        CommandRunnerMock::execute
            .some_call(matching!(
                _,
                "cargo",
                [
                    "run",
                    "--locked",
                    "-p",
                    "runner-cli",
                    "--bin",
                    "agent-runner",
                    "--",
                    "--version"
                ],
                OutputMode::Capture
            ))
            .returns(Ok(output("agent-runner 0.0.0\n"))),
    );

    let error = run(Path::new("workspace"), &runner).unwrap_err();

    assert!(matches!(
        error,
        Error::UnexpectedVersion {
            binary: "agent-runner",
            version: env!("CARGO_PKG_VERSION"),
        }
    ));
}

fn output(stdout: &str) -> Output {
    Output {
        status: ExitStatus::default(),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}
