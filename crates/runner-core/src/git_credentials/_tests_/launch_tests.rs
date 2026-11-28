//! Verify the Git configuration for the runner's executable path.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::Path;

use super::GitCredentialConfig;

#[test]
fn git_helper_quotes_the_runner_executable_and_keeps_its_path_bytes() {
    let config = GitCredentialConfig {
        program: Path::new(OsStr::from_bytes(b"/opt/runner\xff's bin")),
    };
    assert_eq!(
        config.entries(),
        [
            ("credential.https://github.com.helper", OsString::new()),
            (
                "credential.https://github.com.helper",
                OsString::from_vec(b"!'/opt/runner\xff'\\''s bin' git-credential".to_vec()),
            ),
        ]
    );
}
