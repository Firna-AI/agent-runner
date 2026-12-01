//! The initial provider input and conversation settings for a process.

use runner_core::protocol::credentials::TurnCredential;
use runner_core::protocol::turns::AgentChoice;
use runner_core::{AgentInput, AgentStart, Conversation};

pub(crate) struct Opening {
    pub(crate) choice: AgentChoice,
    pub(crate) initial: AgentInput,
    pub(crate) instructions: Option<String>,
    pub(crate) conversation: Option<Conversation>,
}

impl Opening {
    pub(crate) fn for_turn(request: AgentStart) -> (Self, TurnCredential) {
        (
            Self {
                choice: request.choice,
                initial: request.initial,
                instructions: request.instructions,
                conversation: request.conversation,
            },
            request.credential,
        )
    }
}
