//! Runner release verification, staging, activation, and rollback.

mod error;

#[cfg(target_os = "linux")]
mod activation;
#[cfg(target_os = "linux")]
mod check;
#[cfg(target_os = "linux")]
mod feed;
#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod install;
#[cfg(target_os = "linux")]
mod manifest;
#[cfg(target_os = "linux")]
mod process;
#[cfg(target_os = "linux")]
mod retention;
#[cfg(target_os = "linux")]
mod staging;
#[cfg(target_os = "linux")]
mod updater;

#[cfg(target_os = "linux")]
pub use activation::{ApplyMode, ApplyStatus};
pub use error::Error;
#[cfg(target_os = "linux")]
pub use updater::{CheckStatus, ReleaseUpdater};
