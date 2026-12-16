//! Claude and Codex agent process drivers.

mod agent_processes;
mod claude;
mod codex;
mod driver;
mod environment;
mod machine_login;
#[cfg(feature = "live")]
mod measure;
mod opening;
mod process;
mod process_lifecycle;
mod process_platform;
mod program;
mod prompt;
mod session;
mod storage;

pub use agent_processes::AgentProcesses;
pub use driver::{CLAUDE_VERSION, CODEX_VERSION, Driver};
#[cfg(feature = "live")]
pub use measure::start_measurement;
