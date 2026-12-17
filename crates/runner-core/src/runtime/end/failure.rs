//! Stable diagnostics for refused turns and agent failures.

use crate::error::AgentError;

/// The reason a turn could not start or finish.
#[derive(Clone, Copy)]
pub(in crate::runtime) enum Failure {
    Agent(AgentError),
    ThreadBusy,
    AgentMismatch,
    InvalidCommand,
    AttachmentMissing,
    Save,
}

impl Failure {
    pub(super) fn description(self) -> (&'static str, &'static str) {
        match self {
            Self::Agent(AgentError::Failed) => ("agent_failed", "The agent process failed."),
            Self::Agent(AgentError::AnswerDropped) => (
                "answer_dropped",
                "The model answer dropped again after continuing.",
            ),
            Self::Agent(AgentError::ResumeFailed) => (
                "resume_failed",
                "The saved conversation could not be resumed.",
            ),
            Self::Agent(AgentError::Unavailable) => (
                "agent_unavailable",
                "The runner did not offer this agent and login kind.",
            ),
            Self::Agent(AgentError::NoLogin) => {
                ("no_login", "The agent program has no working login.")
            }
            Self::ThreadBusy => ("thread_busy", "The thread has an unfinished turn."),
            Self::AgentMismatch => ("agent_mismatch", "The thread belongs to a different agent."),
            Self::InvalidCommand => (
                "invalid_command",
                "The runner could not read the turn command.",
            ),
            Self::AttachmentMissing => (
                "attachment_missing",
                "A message attachment is missing or incomplete.",
            ),
            Self::Save => (
                "state_save_failed",
                "The runner could not save the start of the turn.",
            ),
        }
    }
}
