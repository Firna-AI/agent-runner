//! Runner lifecycle, output, and negotiation scenarios.

mod budgets;
mod closing;
mod connection_pressure;
mod file_input;
mod file_pressure;
mod file_services;
mod file_steering;
mod git_credentials;
mod lifecycle;
mod link;
mod machine_login;
mod note_budget;
mod output;
mod reconnect_logs;
mod replay;
mod revocation;
mod secrets;
mod services;
mod stats;
mod stop;
mod validation;

#[cfg(target_os = "linux")]
mod updates;
