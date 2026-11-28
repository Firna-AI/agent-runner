//! CPU, memory, and disk measurements for the runner.

#![warn(unreachable_pub)]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod platform;
mod reader;

pub use reader::SystemStats;
