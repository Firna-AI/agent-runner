//! Diagnostics that omit settings, provider responses, and credentials.

/// A failure to configure, start, or run the sidecar.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The sidecar settings file could not be read.
    #[error("[runner-sidecar] could not read private settings")]
    SettingsFile,
    /// The settings, keys, or login definitions are invalid.
    #[error("[runner-sidecar] invalid settings")]
    Settings,
    /// A private credential file could not be read or saved.
    #[error("[runner-sidecar] could not access the login store")]
    Store,
    /// The sidecar could not load or save its turn-token deny list.
    #[error("[runner-sidecar] could not access the turn revocation store")]
    Revocations,
    /// The sidecar could not configure its HTTP client.
    #[error("[runner-sidecar] could not start the HTTP client")]
    Client,
    /// The listener could not bind or serve.
    #[error("[runner-sidecar] could not serve the gateway address")]
    Listener,
}

/// The turn token did not pass validation.
#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/token] invalid turn token")]
pub struct InvalidToken;

/// The login is unknown, or the gateway could not read, refresh, or save it.
/// It carries no detail, so it holds no token and no store error.
#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/oauth] login unavailable")]
pub struct LoginUnavailable;
