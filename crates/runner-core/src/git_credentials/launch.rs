//! GitHub-only credential helper configuration for an agent process.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};

use crate::agent::AgentStart;
use crate::secrets::HelperCommands;

const HELPER: &str = "credential.https://github.com.helper";

/// The Git configuration that installs the runner's credential helper for a turn.
pub struct GitCredentialConfig<'a> {
    helpers: &'a HelperCommands,
}

impl GitCredentialConfig<'_> {
    /// Apply these entries in order after inherited Git configuration.
    pub fn entries(&self) -> [(&'static str, OsString); 2] {
        let mut command = vec![b'!'];
        push_quoted(&mut command, self.helpers.program().as_os_str().as_bytes());
        for arg in self.helpers.git_credential_args() {
            command.push(b' ');
            push_quoted(&mut command, arg.as_bytes());
        }
        [
            (HELPER, OsString::new()),
            (HELPER, OsString::from_vec(command)),
        ]
    }
}

fn push_quoted(command: &mut Vec<u8>, value: &[u8]) {
    command.push(b'\'');
    for &byte in value {
        if byte == b'\'' {
            command.extend_from_slice(b"'\\''");
        } else {
            command.push(byte);
        }
    }
    command.push(b'\'');
}

impl AgentStart {
    /// Get the scoped Git helper configuration for a turn with a Git credential route.
    pub fn git_credential_config(&self) -> Option<GitCredentialConfig<'_>> {
        self.credential.gateway()?.git_credential_url.as_ref()?;
        Some(GitCredentialConfig {
            helpers: self.runner_mcp.helpers(),
        })
    }
}

#[cfg(test)]
#[path = "_tests_/launch_tests.rs"]
mod launch_tests;
