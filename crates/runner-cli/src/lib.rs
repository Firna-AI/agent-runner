//! Compose the standard runner in a host program.

mod composition;
mod git_credential;
mod mcp;
mod process;
mod revoke_turn;

pub use composition::Composition;
pub use git_credential::git_credential;
pub use mcp::serve_mcp;
pub use process::{release, shutdown_signal};
/// The shared force-stop handle for an embedded runner's agent processes.
pub use runner_agents::AgentProcesses;
