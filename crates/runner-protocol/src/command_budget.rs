//! Connection-local command budget renewals.

use serde::{Deserialize, Serialize};

use crate::wire::PositiveCount;

/// A grant of additional command slots from the runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "command.budget")]
pub struct CommandBudget {
    /// How many commands the backend may now send in addition to its unused slots.
    pub commands: PositiveCount,
}
