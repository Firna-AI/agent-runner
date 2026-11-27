//! Translate typed agent output to events for a running turn.

use std::collections::BTreeSet;

use runner_protocol::events::BuiltinEvent;
use runner_protocol::ids::MessageId;
use runner_protocol::tool_details::ToolUpdated;
use runner_protocol::turn_events::{AssistantCompleted, AssistantDelta, TurnContext};

use crate::agent::ReplyOutput;
use crate::error::Error;

use super::Shared;

pub(super) async fn emit_output(
    shared: &Shared,
    turn: &TurnContext,
    output: ReplyOutput,
    messages: &[MessageId],
) -> Result<(), Error> {
    let filter = &shared.services.filter;
    let event = match output {
        ReplyOutput::Thinking => BuiltinEvent::TurnThinking(turn.clone()),
        ReplyOutput::Delta { id, text } => {
            filter.identity(id.as_str())?;
            BuiltinEvent::AssistantDelta(AssistantDelta {
                turn: turn.clone(),
                message_id: id,
                text,
            })
        }
        ReplyOutput::Completed {
            id,
            text,
            mut answers,
        } => {
            filter.identity(id.as_str())?;
            let mut seen = BTreeSet::new();
            answers.retain(|id| messages.contains(id) && seen.insert(id.clone()));
            BuiltinEvent::AssistantCompleted(AssistantCompleted {
                turn: turn.clone(),
                message_id: id,
                text,
                user_message_ids: answers,
            })
        }
        ReplyOutput::Tool(tool) => {
            filter.identity(tool.id.as_str())?;
            BuiltinEvent::ToolUpdated(ToolUpdated {
                turn: turn.clone(),
                tool,
            })
        }
    };
    shared.emit(event).await
}
