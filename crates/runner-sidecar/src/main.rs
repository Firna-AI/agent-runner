//! Entry point for the agent runner credential sidecar.

use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    if env::args_os().skip(1).eq(["--version"]) {
        println!("{} {}", env!("CARGO_BIN_NAME"), env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    eprintln!("Use `{} --version`.", env!("CARGO_BIN_NAME"));
    ExitCode::FAILURE
}
