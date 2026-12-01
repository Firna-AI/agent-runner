//! Git's credential helper protocol and sidecar client.

pub mod client;

use std::io::{BufRead, Write};

use runner_protocol::sensitive::SensitiveString;
use serde::{Deserialize, Serialize};

use crate::login_record::valid_secret;

const MAX_GIT_INPUT: u64 = 128 * 1024;

#[derive(Deserialize, Serialize)]
pub(crate) struct Grant {
    pub(crate) token: SensitiveString,
}

/// The helper's local connection to the runner.
#[cfg_attr(test, unimock::unimock(api = RunnerMock))]
#[async_trait::async_trait]
pub trait Runner: Send + Sync {
    /// Request a GitHub token for the current agent process.
    async fn token(&self) -> Option<SensitiveString>;
}

/// Failure to read the Git request or write its credential output.
#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/git] could not exchange credentials with Git")]
pub struct IoError;

/// Process one Git helper operation.
pub async fn execute(
    operation: &str,
    input: impl BufRead,
    mut output: impl Write,
    runner: &dyn Runner,
) -> Result<(), IoError> {
    match operation {
        "get" if !https_github(input)? => return Ok(()),
        "get" | "token" => {}
        _ => return Ok(()),
    };
    let Some(token) = runner.token().await.filter(valid_secret) else {
        return Ok(());
    };
    if operation == "token" {
        writeln!(output, "{}", token.expose()).or(Err(IoError))?;
    } else {
        writeln!(
            output,
            "username=x-access-token\npassword={}\n",
            token.expose()
        )
        .or(Err(IoError))?;
    }
    output.flush().or(Err(IoError))
}

fn https_github(input: impl BufRead) -> Result<bool, IoError> {
    let mut input = input.take(MAX_GIT_INPUT);
    let mut line = Vec::new();
    let mut protocol = None;
    let mut host = None;
    loop {
        line.clear();
        let size = input.read_until(b'\n', &mut line).or(Err(IoError))?;
        let field = line.strip_suffix(b"\n").unwrap_or(&line);
        let field = field.strip_suffix(b"\r").unwrap_or(field);
        if size == 0 || (input.limit() > 0 && field.is_empty()) {
            return Ok(input.limit() > 0 && protocol == Some(true) && host == Some(true));
        }
        if let Some(value) = field.strip_prefix(b"protocol=")
            && protocol.replace(value == b"https").is_some()
        {
            return Ok(false);
        }
        if let Some(value) = field.strip_prefix(b"host=")
            && host.replace(value == b"github.com").is_some()
        {
            return Ok(false);
        }
    }
}

#[cfg(test)]
#[path = "_tests_/helper_tests.rs"]
mod helper_tests;
