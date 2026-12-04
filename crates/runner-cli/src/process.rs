//! Release metadata and shutdown signals for the runner process.

use runner_core::protocol::handshake::Release;
use runner_core::{Error, Shutdown};
use tokio::signal::unix::{SignalKind, signal};

/// Return the version, target, and features of the runner build.
pub fn release() -> Release {
    Release {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        target: env!("RUNNER_BUILD_TARGET").to_owned(),
        features: env!("RUNNER_BUILD_FEATURES")
            .split_terminator(',')
            .map(str::to_owned)
            .collect(),
    }
}

/// Register for SIGINT and SIGTERM and return a shutdown future.
/// Call this from a Tokio runtime with I/O enabled.
pub fn shutdown_signal() -> Result<Shutdown, Error> {
    let mut interrupt = signal(SignalKind::interrupt()).or(Err(Error::Task))?;
    let mut terminate = signal(SignalKind::terminate()).or(Err(Error::Task))?;
    Ok(Box::pin(async move {
        tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
    }))
}
