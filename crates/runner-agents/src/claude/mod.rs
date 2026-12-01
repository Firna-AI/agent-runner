//! Claude Code over its stream-json input, output, and control channel.

mod background;
mod children;
mod events;
mod inputs;
mod launch;
mod output;
mod session;
mod wire;

#[cfg(feature = "live")]
pub(crate) use self::launch::start_measurement;
pub(crate) use self::launch::{VERSION, start};
