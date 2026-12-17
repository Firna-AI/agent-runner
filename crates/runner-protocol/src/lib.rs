//! Wire types and in-memory JSON codec for the runner protocol.

pub mod backend_tools;
pub mod codec;
pub mod command_budget;
pub mod commands;
pub mod credentials;
pub mod envelope;
pub mod error;
pub mod events;
pub mod extensions;
pub mod files;
pub mod handshake;
pub mod ids;
pub mod json;
pub mod limits;
pub mod machine_login;
pub mod optional_reports;
pub mod refusals;
pub mod replies;
pub mod secrets;
pub mod sensitive;
pub mod stats;
pub mod stop;
pub mod tool_details;
pub mod turn_events;
pub mod turns;
pub mod wire;

mod tagged;

#[cfg(test)]
#[path = "_tests_/mod.rs"]
mod tests;
