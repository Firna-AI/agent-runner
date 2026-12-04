//! Provider exchanges and durable OAuth rotation.

mod grant_error;
pub(crate) mod provider;
mod record;
mod renewal;
mod report;
mod retry;
mod rotation;
mod rotation_state;
pub(crate) mod store;

pub(crate) use self::rotation::{OAuth, SelectError};

/// A login could not be refreshed or saved.
#[derive(Debug, thiserror::Error)]
#[error("[runner-sidecar/oauth] login unavailable")]
pub struct LoginUnavailable;

#[cfg(test)]
#[path = "_tests_/acquisition_tests.rs"]
mod acquisition_tests;
#[cfg(test)]
#[path = "_tests_/renewal_tests.rs"]
mod renewal_tests;
#[cfg(test)]
#[path = "_tests_/report_tests.rs"]
mod report_tests;
#[cfg(test)]
#[path = "_tests_/retry_tests.rs"]
mod retry_tests;
#[cfg(test)]
#[path = "_tests_/rotation_tests.rs"]
mod rotation_tests;
