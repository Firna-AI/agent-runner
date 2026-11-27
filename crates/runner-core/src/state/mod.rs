//! Durable state and the serial save boundary for the outbox.

mod journal;
mod outbox;
mod records;

pub(crate) use journal::{Change, Journal};
pub(crate) use records::{OpenTurn, State, ThreadRecord, TurnRecord};

#[cfg(test)]
#[path = "../_tests_/state_tests.rs"]
mod state_tests;
