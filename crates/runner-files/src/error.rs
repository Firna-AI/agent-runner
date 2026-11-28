//! File service failures, projected to stable protocol errors at the boundary.

use std::io;

use runner_core::protocol::files::reads::FileError;
use runner_core::protocol::wire::{Count, MAX_SAFE_INTEGER};
use thiserror::Error;

#[derive(Debug, Error)]
pub(crate) enum Error {
    #[error("[runner-files] the path does not exist")]
    Missing,
    #[error("[runner-files] the path is unavailable")]
    Unavailable,
    #[error("[runner-files] the file is too large")]
    TooLarge { size: u64, limit: u64 },
    #[error("[runner-files] could not inspect the Git work tree")]
    Git(#[from] git2::Error),
    #[error("[runner-files] could not represent the protocol value")]
    Protocol(#[from] runner_core::protocol::error::Error),
}

pub(crate) type Result<T> = std::result::Result<T, Error>;

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            _ => Self::Unavailable,
        }
    }
}

impl From<rustix::io::Errno> for Error {
    fn from(error: rustix::io::Errno) -> Self {
        io::Error::from(error).into()
    }
}

impl From<Error> for FileError {
    fn from(error: Error) -> Self {
        match error {
            Error::Missing => Self::NotFound {
                message: "The file does not exist.".into(),
            },
            Error::TooLarge { size, limit } => Self::TooLarge {
                message: "The file exceeds the byte limit.".into(),
                size_bytes: count(size),
                limit_bytes: count(limit),
            },
            _ => Self::Unavailable {
                message: "The file is unavailable.".into(),
            },
        }
    }
}

pub(crate) fn count(value: u64) -> Count {
    Count::new(value.min(MAX_SAFE_INTEGER)).unwrap_or(Count::ZERO)
}

pub(crate) fn check_size(size: u64, limit: u64) -> Result<()> {
    if size > limit {
        return Err(Error::TooLarge { size, limit });
    }
    Ok(())
}
