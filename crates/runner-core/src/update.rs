//! Host services for checking, confirming, and replacing a runner release.

use std::convert::Infallible;

use async_trait::async_trait;
use runner_protocol::handshake::ProtocolVersion;

use crate::error::ServiceError;

/// Whether an update check can finish with the available backend information.
#[derive(Clone, Copy)]
pub enum CheckOutcome {
    /// The check completed.
    Complete,
    /// The first valid welcome is needed before the release can be staged.
    AwaitingWelcome,
}

/// The reason an update service operation did not complete.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateError {
    /// The release failed a trust or compatibility check.
    Refused,
    /// An update operation could not complete.
    Failed,
}

/// An idle replacement returned control to the old process.
#[derive(Clone, Copy, Debug)]
pub enum SwapError {
    /// The active release is unchanged and the runner can reconnect.
    Unchanged,
    /// The active release changed and the supervisor must start the runner again.
    Changed,
}

/// The updater used by one runner process.
#[cfg_attr(test, unimock::unimock(api = UpdaterMock))]
#[async_trait]
pub trait Updater: Send + Sync {
    /// Whether the implementation can check for an update on this host.
    fn available(&self) -> bool;

    /// Check for updates with the service's generic error contract.
    async fn check(&self) -> Result<(), ServiceError>;

    /// Check and stage an eligible release.
    async fn check_release(&self) -> Result<CheckOutcome, UpdateError> {
        self.check().await.or(Err(UpdateError::Failed))?;
        Ok(CheckOutcome::Complete)
    }

    /// Whether this start must obtain a welcome before its deadline.
    async fn pending_confirmation(&self) -> Result<bool, UpdateError> {
        Ok(false)
    }

    /// Record the backend's accepted versions and confirm the running release.
    async fn welcome(&self, _accepted: &[ProtocolVersion]) -> Result<(), UpdateError> {
        Ok(())
    }

    /// Whether the confirmed running release has an eligible staged replacement.
    async fn staged(&self) -> Result<bool, UpdateError> {
        Ok(false)
    }

    /// Activate the staged release and replace this process after the connection closes.
    async fn swap(&self) -> Result<Infallible, SwapError> {
        Err(SwapError::Unchanged)
    }
}
