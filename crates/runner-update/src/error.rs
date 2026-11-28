//! Update errors with diagnostics that omit feed and local path data.

use thiserror::Error;

/// An update operation could not complete.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum Error {
    /// The build or settings disable updates.
    #[error("[runner-update] self-update is disabled")]
    Disabled,
    /// The feed URL or install configuration is invalid.
    #[error("[runner-update] invalid update configuration")]
    Configuration,
    /// An embedded public key or the build identity is invalid.
    #[error("[runner-update] invalid update build metadata")]
    Build,
    /// The manifest could not be parsed.
    #[error("[runner-update] invalid signed release manifest")]
    Manifest,
    /// None of the signatures matched an embedded public key.
    #[error("[runner-update] no trusted release signature")]
    Signature,
    /// The release targets a different build.
    #[error("[runner-update] release target or features differ from this build")]
    BuildMismatch,
    /// The version is older than the active release.
    #[error("[runner-update] release is older than the active release")]
    Downgrade,
    /// The last welcome does not accept the signed protocol version.
    #[error("[runner-update] release protocol was not accepted by the backend")]
    Protocol,
    /// A previous attempt to start this version failed.
    #[error("[runner-update] release failed to start before")]
    FailedRelease,
    /// A release part was missing or differed from its signed size or digest.
    #[error("[runner-update] release part failed verification")]
    Part,
    /// The feed or an eligible part could not be downloaded.
    #[error("[runner-update] could not download update data")]
    Download,
    /// The release store could not be accessed or committed.
    #[error("[runner-update] could not access the release store")]
    Store,
    /// The operation requires the install folder owner.
    #[error("[runner-update] apply requires the install folder owner")]
    Owner,
    /// The install or process replacement command could not run.
    #[error("[runner-update] could not start the update command or release")]
    Process,
}

impl Error {
    /// Whether the signed release was refused on compatibility or trust grounds.
    pub fn refused(self) -> bool {
        matches!(
            self,
            Self::Manifest
                | Self::Signature
                | Self::BuildMismatch
                | Self::Downgrade
                | Self::Protocol
                | Self::FailedRelease
                | Self::Part
        )
    }
}
