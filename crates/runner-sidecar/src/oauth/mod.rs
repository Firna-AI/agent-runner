//! Provider exchanges and durable OAuth rotation.

pub(crate) mod provider;
mod renewal;
mod rotation;
pub(crate) mod store;

pub(crate) use self::rotation::OAuth;

/// A login could not be refreshed or saved.
#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/oauth] login unavailable")]
pub struct LoginUnavailable;

#[cfg(test)]
#[path = "_tests_/rotation_tests.rs"]
mod rotation_tests;
