//! Subprocess execution for workspace checks.

use std::io;
use std::iter;
use std::path::Path;
use std::process::{Command, Output, Stdio};

#[cfg(test)]
use unimock::unimock;

use crate::error::{Error, Result};

/// How to handle a subprocess's standard output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputMode {
    /// Keep output for the caller.
    Capture,
    /// Send output to the terminal.
    Inherit,
}

/// Run a command with the workspace as its working directory.
#[cfg_attr(test, unimock(api = CommandRunnerMock))]
pub(crate) trait CommandRunner {
    /// Execute the command and return its exit status and captured output.
    fn execute(
        &self,
        root: &Path,
        program: &str,
        args: &[&str],
        output_mode: OutputMode,
    ) -> io::Result<Output>;
}

/// Run commands as local subprocesses.
pub(crate) struct ProcessRunner;

impl CommandRunner for ProcessRunner {
    fn execute(
        &self,
        root: &Path,
        program: &str,
        args: &[&str],
        output_mode: OutputMode,
    ) -> io::Result<Output> {
        let stdout = match output_mode {
            OutputMode::Capture => Stdio::piped(),
            OutputMode::Inherit => Stdio::inherit(),
        };
        Command::new(program)
            .current_dir(root)
            .args(args)
            .stdout(stdout)
            .stderr(Stdio::inherit())
            .output()
    }
}

/// Run a command and require a successful exit.
pub(crate) fn run(
    root: &Path,
    runner: &dyn CommandRunner,
    program: &str,
    args: &[&str],
    output_mode: OutputMode,
) -> Result<Vec<u8>> {
    match runner.execute(root, program, args, output_mode) {
        Ok(output) if output.status.success() => Ok(output.stdout),
        Ok(output) => Err(Error::CommandFailed {
            command: command_label(program, args),
            status: output.status,
        }),
        Err(source) => Err(Error::CommandStart {
            command: command_label(program, args),
            source,
        }),
    }
}

fn command_label(program: &str, args: &[&str]) -> String {
    iter::once(program)
        .chain(args.iter().copied())
        .collect::<Vec<_>>()
        .join(" ")
}
