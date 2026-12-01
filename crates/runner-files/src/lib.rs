//! File reports, Git changes, and watches for configured roots.

mod attachments;
mod context;
mod error;
mod git;
mod paths;
#[cfg(target_os = "linux")]
mod ports;
mod program;
mod roots;
mod service;
mod skills;
mod tree;
mod watch;

pub use service::Files;
#[cfg(feature = "org-skills")]
pub use skills::OrgSkillsFetcher;
