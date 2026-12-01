//! Connection-local command budget renewals.

use serde::{Deserialize, Serialize};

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
#[serde(tag = "type", rename = "command.budget")]
pub struct CommandBudget {
    /// Additional ordinary command slots.
    pub commands: Count,
    /// Additional note command slots, when the note allowance is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notices: Option<Count>,
}
