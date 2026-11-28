//! Codex App Server over its JSON-RPC stdio transport.

mod children;
mod events;
mod launch;
mod root;
mod rpc;
mod session;
mod threads;
mod tools;
mod wire;

pub(crate) use self::launch::{VERSION, start};
