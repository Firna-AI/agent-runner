//! The runner's private tool server and approval-gated command execution.

#[cfg(target_os = "linux")]
mod capture;
mod config;
mod framing;
mod git_credential;
mod mcp;
mod pending;
#[cfg(target_os = "linux")]
mod process;
mod registry;
mod rpc;
#[cfg(target_os = "linux")]
mod scope;
mod service;
mod socket;
mod wire;

pub use self::config::{HelperCommands, RunnerMcp};
pub use self::mcp::{McpError, McpServer, StdioMcp};
pub(crate) use self::registry::Tools;
pub(crate) use self::socket::ToolSocket;
pub(crate) use self::wire::SECRET_TOOL;
