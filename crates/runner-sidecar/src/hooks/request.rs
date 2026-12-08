//! The request hooks of a backend and the values that they get.

use std::fmt;

use axum::body::Bytes;
use axum::http::StatusCode;
use uuid::Uuid;

use crate::token::Claims;

use super::route::Route;

/// The ID of one model or Git request that the gateway serves for a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RequestId(Uuid);

impl RequestId {
    /// A new random (version 4) ID.
    pub(crate) fn random() -> Self {
        Self(Uuid::new_v4())
    }

    /// The ID with this value, for backends and their tests.
    pub const fn from_u128(value: u128) -> Self {
        Self(Uuid::from_u128(value))
    }

    /// The value of the ID.
    pub const fn as_u128(self) -> u128 {
        self.0.as_u128()
    }
}

impl fmt::Display for RequestId {
    /// Write the ID as a hyphenated lower-case UUID.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0.hyphenated(), formatter)
    }
}

/// A request that the gateway is about to serve for a turn.
#[derive(Clone)]
#[non_exhaustive]
pub struct RequestStart {
    /// The ID of the request. Its end call and its usage record carry the
    /// same ID.
    pub id: RequestId,
    /// The signed claims of the verified turn token.
    pub claims: Claims,
    /// The gateway route of the request.
    pub route: Route,
    /// The body exactly as the upstream gets it. Empty for the Git route
    /// and the body-less GET routes.
    pub body: Bytes,
}

impl RequestStart {
    /// Describe a request, for backends and their tests.
    pub fn new(id: RequestId, claims: Claims, route: Route, body: Bytes) -> Self {
        Self {
            id,
            claims,
            route,
            body,
        }
    }
}

/// Why a backend refuses a request at its start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestRefusal {
    /// The turn may not start this request. HTTP 403, type
    /// `permission_error`, code `request_refused`.
    Refused,
    /// The request must wait until other requests end. HTTP 429, type
    /// `rate_limit_error`, code `request_busy`, no `retry-after`, so the
    /// agent program retries with its own backoff.
    Busy,
    /// The backend could not decide. HTTP 503, type `api_error`, code
    /// `request_check_unavailable`.
    Unavailable,
}

/// How a request that the start hook admitted ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestEnd {
    /// The ID that the start call of the request carried.
    pub id: RequestId,
    /// The HTTP status of the gateway's answer to the agent: the upstream
    /// status, or the status of the gateway's own refusal. `None` when the
    /// request ended with no answer, for example when the agent closed its
    /// connection before the answer's headers.
    pub status: Option<StatusCode>,
    /// Whether the usage sink gets a usage record of this answer: the
    /// gateway wrapped its body for metering. The record can reach the
    /// sink before or after this call.
    pub records_usage: bool,
}

impl RequestEnd {
    /// Describe the end of a request, for backends and their tests.
    pub fn new(id: RequestId, status: Option<StatusCode>, records_usage: bool) -> Self {
        Self {
            id,
            status,
            records_usage,
        }
    }
}

/// The calls of a backend at the start and the end of each model and Git
/// request of a turn.
#[cfg_attr(test, unimock::unimock(api = RequestHooksMock))]
#[async_trait::async_trait]
pub trait RequestHooks: Send + Sync {
    /// Admit or refuse a request that passed the checks of the gateway,
    /// before the final read of its login. The call runs to its end, also
    /// when the agent leaves the request.
    async fn start(&self, request: RequestStart) -> Result<(), RequestRefusal>;

    /// Learn how a request that `start` admitted ended. The gateway calls
    /// this once for each admitted request, on a background task that
    /// `Gateway::finish` waits for.
    async fn end(&self, end: RequestEnd);
}

#[cfg(test)]
#[path = "_tests_/request_tests.rs"]
mod request_tests;
