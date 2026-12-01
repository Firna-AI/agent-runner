//! Errors reported by workspace automation.

use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::str::Utf8Error;

use thiserror::Error;

/// Result of a workspace automation operation.
pub(crate) type Result<T> = std::result::Result<T, Error>;

/// A failed workspace automation operation.
#[derive(Debug, Error)]
pub(crate) enum Error {
    /// Cargo did not supply the task runner package directory.
    #[error(
        "[xtask/workspace] CARGO_MANIFEST_DIR is missing. Invoke this command with cargo xtask."
    )]
    MissingManifestDir,
    /// The task runner package directory has no workspace parent.
    #[error("[xtask/workspace] manifest directory {manifest_dir:?} has no parent")]
    MissingWorkspaceParent { manifest_dir: PathBuf },
    /// A subprocess did not start.
    #[error("[xtask/command] failed to start `{command}`: {source}")]
    CommandStart { command: String, source: io::Error },
    /// A subprocess did not exit successfully.
    #[error("[xtask/command] `{command}` failed with {status}")]
    CommandFailed { command: String, status: ExitStatus },
    /// The file-length check could not read a source file or directory.
    #[error("[xtask/file_length] failed to read `{path}`: {source}")]
    ReadPath { path: PathBuf, source: io::Error },
    /// Git listed a source path that this check could not decode.
    #[error("[xtask/file_length] Git returned a non-UTF-8 path: {source}")]
    InvalidGitPath { source: Utf8Error },
    /// One or more Rust files exceeded the cap.
    #[error("[xtask/file_length] found {count} violations\n{details}")]
    FileLengthViolations { count: usize, details: String },
    /// A binary reported a version other than the workspace version.
    #[error("[xtask/smoke] expected `{binary} --version` to print `{binary} {version}`")]
    UnexpectedVersion {
        binary: &'static str,
        version: &'static str,
    },
}
