//! GitHub-only credential helper configuration for an agent process.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use crate::agent::AgentStart;

const HELPER: &str = "credential.https://github.com.helper";

/// The Git configuration that installs the runner's credential helper for a turn.
pub struct GitCredentialConfig<'a> {
    program: &'a Path,
}

impl GitCredentialConfig<'_> {
    /// Apply these entries in order after inherited Git configuration.
    pub fn entries(&self) -> [(&'static str, OsString); 2] {
        let mut command = b"!'".to_vec();
        for &byte in self.program.as_os_str().as_bytes() {
            if byte == b'\'' {
                command.extend_from_slice(b"'\\''");
            } else {
                command.push(byte);
            }
        }
        command.extend_from_slice(b"' git-credential");
        [
            (HELPER, OsString::new()),
            (HELPER, OsString::from_vec(command)),
        ]
    }
}

impl AgentStart {
    /// Get the scoped Git helper configuration for a turn with a Git credential route.
    pub fn git_credential_config(&self) -> Option<GitCredentialConfig<'_>> {
        self.credential.git_credential_url.as_ref()?;
        Some(GitCredentialConfig {
            program: self.runner_mcp.command(),
        })
    }
}

#[cfg(test)]
#[path = "_tests_/launch_tests.rs"]
mod launch_tests;
