//! Durable assembly of consecutive UTF-8 tool detail parts.

use runner_protocol::limits::MAX_TOOL_DETAIL_BYTES;
use runner_protocol::refusals::RefusalReason;
use runner_protocol::tool_details::{AgentTool, ToolDetailPart, ToolUpdated};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::wire::PositiveCount;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(crate) struct ToolAssembly {
    turn: TurnContext,
    tool: AgentTool,
    detail: String,
    expected_part: PositiveCount,
}

impl ToolAssembly {
    pub(crate) fn accept(
        pending: &mut Option<Self>,
        part: ToolDetailPart,
    ) -> Result<Option<ToolUpdated>, RefusalReason> {
        let mut assembly = if part.part_number == PositiveCount::ONE {
            Self {
                turn: part.turn.clone(),
                tool: part.tool.ok_or(RefusalReason::Invalid)?,
                detail: String::new(),
                expected_part: PositiveCount::ONE,
            }
        } else {
            pending.take().ok_or(RefusalReason::Invalid)?
        };
        if part.turn != assembly.turn
            || part.tool_id != assembly.tool.id
            || part.part_number != assembly.expected_part
            || assembly.detail.len() + part.detail.len() > MAX_TOOL_DETAIL_BYTES
        {
            return Err(RefusalReason::Invalid);
        }
        assembly.detail.push_str(&part.detail);

        if part.final_part {
            *pending = None;
            assembly.tool.detail = Some(assembly.detail);
            return Ok(Some(ToolUpdated {
                turn: assembly.turn,
                tool: assembly.tool,
            }));
        }
        let Ok(next_part) = part.part_number.next() else {
            return Err(RefusalReason::Invalid);
        };
        assembly.expected_part = next_part;
        *pending = Some(assembly);
        Ok(None)
    }
}
