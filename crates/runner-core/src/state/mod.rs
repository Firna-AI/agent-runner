//! Durable state and the serial save boundary for the outbox.

mod budget;
mod file_deltas;
mod guards;
mod journal;
mod outbox;
mod records;
mod snapshots;
mod storage;

pub(crate) use guards::GuardKey;
pub(crate) use journal::{Change, Journal};
pub(crate) use records::{OpenTurn, State, ThreadRecord, TurnRecord};

#[cfg(test)]
#[path = "../_tests_/state_tests.rs"]
mod state_tests;

#[cfg(test)]
#[path = "../_tests_/retention_tests.rs"]
mod retention_tests;
