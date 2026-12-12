//! Credential sidecar and model gateway.

mod account;
mod clock;
mod destination;
mod endpoint;
pub mod error;
mod file_logins;
mod gateway;
pub mod git;
mod headers;
pub mod hooks;
mod http;
mod jobs;
mod login_record;
pub mod logins;
mod oauth;
mod proxy;
mod redaction;
mod refusal;
pub mod revocation;
mod server;
mod settings;
mod storage;
pub mod token;
mod upload;
pub mod usage;
mod warning;

#[cfg(test)]
#[path = "_tests_/tracing_capture.rs"]
mod tracing_capture;

pub use self::gateway::{Gateway, GatewaySettings};
