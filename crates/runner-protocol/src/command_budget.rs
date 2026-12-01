//! Connection-local command budget renewals.

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::wire::Count;

/// An independently counted allowance for queued commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandClass {
    /// Ordinary commands, including report repairs.
    Ordinary,
    /// Commands that carry only app notes.
    Notice,
}

/// A grant of additional command slots from the runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename = "command.budget",
    try_from = "WireCommandBudget"
)]
pub struct CommandBudget {
    commands: Count,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notices: Option<Count>,
}

impl CommandBudget {
    /// Construct a grant with at least one additional slot.
    pub fn new(commands: Count, notices: Option<Count>) -> Result<Self, Error> {
        if commands == Count::ZERO && notices.unwrap_or(Count::ZERO) == Count::ZERO {
            return Err(Error::EmptyCommandBudget);
        }
        Ok(Self { commands, notices })
    }

    /// Additional ordinary command slots.
    pub const fn commands(self) -> Count {
        self.commands
    }

    /// Additional note command slots, when the note allowance is active.
    pub const fn notices(self) -> Option<Count> {
        self.notices
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename = "command.budget")]
struct WireCommandBudget {
    commands: Count,
    notices: Option<Count>,
}

impl TryFrom<WireCommandBudget> for CommandBudget {
    type Error = Error;

    fn try_from(wire: WireCommandBudget) -> Result<Self, Error> {
        Self::new(wire.commands, wire.notices)
    }
}
