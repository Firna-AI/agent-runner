//! Verify the quoting of the Git credential helper command.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

use crate::secrets::HelperCommands;

use super::GitCredentialConfig;

#[test]
fn git_helper_quotes_the_runner_executable_and_keeps_its_path_bytes() {
    let program = OsString::from_vec(b"/opt/runner\xff's bin".to_vec());
    let helpers = HelperCommands::new(program.into());
    let config = GitCredentialConfig { helpers: &helpers };
    assert_eq!(
        config.entries(),
        [
            ("credential.https://github.com.helper", OsString::new()),
            (
                "credential.https://github.com.helper",
                OsString::from_vec(b"!'/opt/runner\xff'\\''s bin' 'git-credential'".to_vec()),
            ),
        ]
    );
}

#[test]
fn git_helper_quotes_each_host_argument() {
    let helpers = HelperCommands::new("/opt/host/bin/host".into()).with_git_credential_args([
        "agent",
        "git credential",
        "host's helper",
    ]);
    let config = GitCredentialConfig { helpers: &helpers };

    assert_eq!(
        config.entries(),
        [
            ("credential.https://github.com.helper", OsString::new()),
            (
                "credential.https://github.com.helper",
                "!'/opt/host/bin/host' 'agent' 'git credential' 'host'\\''s helper'".into(),
            ),
        ]
    );
}
