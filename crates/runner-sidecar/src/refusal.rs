//! Stable refusal codes with credential-free messages.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Response};
use serde::Serialize;

use crate::error::LoginUnavailable;
use crate::hooks::RequestRefusal;
use crate::http::SendError;

pub(crate) enum Refusal {
    InvalidTurn { chatgpt: bool },
    Route,
    Client,
    Request,
    TooLarge,
    Upstream,
    UpstreamRefused,
    Login,
    RevocationStore,
    Hook(RequestRefusal),
}

#[derive(Serialize)]
struct Answer {
    r#type: &'static str,
    error: Problem,
}

#[derive(Serialize)]
struct Problem {
    r#type: &'static str,
    code: &'static str,
    message: &'static str,
}

impl Refusal {
    pub(crate) fn response(self) -> Response {
        let (status, kind, code, message) = match self {
            Self::InvalidTurn { chatgpt } => (
                if chatgpt {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::UNAUTHORIZED
                },
                "authentication_error",
                "turn_token_invalid",
                "The turn token is invalid.",
            ),
            Self::Route => (
                StatusCode::NOT_FOUND,
                "not_found_error",
                "model_route_not_found",
                "The gateway route is unavailable.",
            ),
            Self::Client => (
                StatusCode::FORBIDDEN,
                "permission_error",
                "model_client_not_allowed",
                "The model client is not allowed.",
            ),
            Self::Request => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "model_request_refused",
                "The model request is invalid.",
            ),
            Self::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
                "model_request_refused",
                "The model request is too large.",
            ),
            Self::Upstream => (
                StatusCode::BAD_GATEWAY,
                "api_error",
                "model_upstream_unavailable",
                "The model upstream is unavailable.",
            ),
            Self::UpstreamRefused => (
                StatusCode::FORBIDDEN,
                "permission_error",
                "model_upstream_refused",
                "The gateway may not connect to the model upstream.",
            ),
            Self::Login => (
                StatusCode::FORBIDDEN,
                "permission_error",
                "login_unavailable",
                "The login is unavailable.",
            ),
            Self::RevocationStore => (
                StatusCode::SERVICE_UNAVAILABLE,
                "api_error",
                "revocation_unavailable",
                "The gateway could not save the turn revocation.",
            ),
            Self::Hook(RequestRefusal::Refused) => (
                StatusCode::FORBIDDEN,
                "permission_error",
                "request_refused",
                "The turn may not start this request.",
            ),
            Self::Hook(RequestRefusal::Busy) => (
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limit_error",
                "request_busy",
                "The request must wait until other requests end.",
            ),
            Self::Hook(RequestRefusal::Unavailable) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "api_error",
                "request_check_unavailable",
                "The gateway could not check the request.",
            ),
        };
        (
            status,
            Json(Answer {
                r#type: "error",
                error: Problem {
                    r#type: kind,
                    code,
                    message,
                },
            }),
        )
            .into_response()
    }
}

impl From<SendError> for Refusal {
    fn from(error: SendError) -> Self {
        match error {
            SendError::Unavailable => Self::Upstream,
            SendError::Refused => Self::UpstreamRefused,
        }
    }
}

impl From<LoginUnavailable> for Refusal {
    fn from(_: LoginUnavailable) -> Self {
        Self::Login
    }
}
