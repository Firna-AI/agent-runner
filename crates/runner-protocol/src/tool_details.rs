//! Tool events, UTF-8 truncation, and envelope-aware detail splitting.

use serde::{Deserialize, Serialize};

use crate::envelope::EventHeader;
use crate::error::{Error, SizeKind};
use crate::events::{BuiltinEvent, Event};
use crate::ids::ToolId;
use crate::limits::{MAX_EVENT_BYTES, MAX_TOOL_DETAIL_BYTES, check_size, envelope_size};
use crate::turn_events::TurnContext;
use crate::wire::{Count, PositiveCount};

/// The function of an agent's tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolKind {
    /// Read existing content.
    Read,
    /// Search content.
    Search,
    /// Create content.
    Create,
    /// Edit existing content.
    Edit,
    /// Run a command or task.
    Run,
    /// Use a computer input or display.
    Computer,
    /// Perform another operation.
    Other,
}

/// The state of an agent's tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolState {
    /// The tool is running.
    Running,
    /// The tool finished.
    Done,
    /// The tool was stopped.
    Stopped,
    /// The tool failed.
    Failed,
}

/// An agent's tool call and its latest detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTool {
    /// The tool call identity.
    pub id: ToolId,
    /// The name of the agent's tool.
    pub name: String,
    /// The function of the tool.
    pub kind: ToolKind,
    /// The target of the operation.
    pub target: String,
    /// The filtered detail text, or null.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub detail: Option<String>,
    /// The filtered UTF-8 bytes omitted before JSON escaping.
    pub omitted_detail_bytes: Count,
    /// The state of the tool.
    pub state: ToolState,
}

/// An update to an agent's tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUpdated {
    /// The event's thread and turn.
    #[serde(flatten)]
    pub turn: TurnContext,
    /// The current tool metadata and detail.
    pub tool: AgentTool,
}

/// One part of a long tool detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDetailPart {
    /// The event's thread and turn.
    #[serde(flatten)]
    pub turn: TurnContext,
    /// The tool that produced the detail.
    pub tool_id: ToolId,
    /// The one-based part number.
    pub part_number: PositiveCount,
    /// Whether this part ends the detail.
    #[serde(rename = "final")]
    pub final_part: bool,
    /// The filtered text in this part.
    pub detail: String,
    /// Metadata with null detail, carried by part one only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<AgentTool>,
}

/// Convert a UTF-16 source before filtering or counting its UTF-8 bytes.
///
/// Each unpaired surrogate becomes U+FFFD. Each valid pair remains one scalar.
pub fn normalize_utf16_detail(detail: &[u16]) -> String {
    String::from_utf16_lossy(detail)
}

/// Keep the longest whole-code-point prefix within the tool detail cap.
///
/// Pass detail through the output filter before calling this function.
/// The second result is the number of omitted UTF-8 bytes.
pub fn truncate_tool_detail(detail: &str) -> (&str, usize) {
    let end = detail.floor_char_boundary(MAX_TOOL_DETAIL_BYTES);
    (&detail[..end], detail.len() - end)
}

/// Prepare the complete set of events for one already-filtered tool update.
///
/// The header is for the prospective first event. Parts use consecutive
/// positions and this same timestamp when measuring the envelope. This
/// function leaves numbering and the single atomic save to the outbox.
pub fn prepare_tool_update(
    header: &EventHeader,
    mut update: ToolUpdated,
) -> Result<Vec<Event>, Error> {
    update.tool.omitted_detail_bytes = Count::ZERO;
    if let Some(detail) = &mut update.tool.detail {
        let (prefix, omitted) = truncate_tool_detail(detail);
        let kept = prefix.len();
        detail.truncate(kept);
        update.tool.omitted_detail_bytes = Count::try_from(omitted)?;
    }

    let event = BuiltinEvent::ToolUpdated(update);
    let size = envelope_size(header, &event)?;
    if size <= MAX_EVENT_BYTES {
        return Ok(vec![Event::Builtin(event)]);
    }
    let BuiltinEvent::ToolUpdated(mut update) = event else {
        return Err(Error::Encode);
    };
    let Some(detail) = update.tool.detail.take() else {
        return Err(Error::TooLarge {
            kind: SizeKind::Event,
            size,
            limit: MAX_EVENT_BYTES,
        });
    };
    split_tool_detail(header, update.turn, update.tool, &detail)
}

fn split_tool_detail(
    header: &EventHeader,
    turn: TurnContext,
    tool: AgentTool,
    mut remaining: &str,
) -> Result<Vec<Event>, Error> {
    let mut header = header.clone();
    let mut part_number = PositiveCount::ONE;
    let tool_id = tool.id.clone();
    let mut tool = Some(tool);
    let mut events = Vec::new();

    loop {
        let event = BuiltinEvent::ToolDetailPart(ToolDetailPart {
            turn: turn.clone(),
            tool_id: tool_id.clone(),
            part_number,
            final_part: true,
            detail: String::new(),
            tool: tool.take(),
        });
        let overhead = envelope_size(&header, &event)?;
        check_size(SizeKind::Event, overhead)?;
        let end = part_end(remaining, overhead, part_number == PositiveCount::ONE)?;
        let BuiltinEvent::ToolDetailPart(mut part) = event else {
            return Err(Error::Encode);
        };
        part.detail.push_str(&remaining[..end]);
        part.final_part = end == remaining.len();
        let final_part = part.final_part;
        events.push(Event::Builtin(BuiltinEvent::ToolDetailPart(part)));
        if final_part {
            return Ok(events);
        }
        remaining = &remaining[end..];
        header.event_number = header.event_number.next()?;
        part_number = part_number.next()?;
    }
}

/// The initial sizing uses `true`. A nonfinal part needs one extra byte for `false`.
fn part_end(remaining: &str, overhead: usize, first: bool) -> Result<usize, Error> {
    let budget = MAX_EVENT_BYTES - overhead;
    let end = fitting_prefix(remaining, budget);
    if end == remaining.len() {
        return Ok(end);
    }
    let nonfinal_overhead = overhead + 1;
    check_size(SizeKind::Event, nonfinal_overhead)?;
    let end = fitting_prefix(remaining, MAX_EVENT_BYTES - nonfinal_overhead);
    if end == 0
        && !first
        && let Some(first_char) = remaining.chars().next()
    {
        check_size(SizeKind::Event, nonfinal_overhead + escaped_len(first_char))?;
    }
    Ok(end)
}

fn fitting_prefix(text: &str, mut budget: usize) -> usize {
    for (index, character) in text.char_indices() {
        let Some(remaining) = budget.checked_sub(escaped_len(character)) else {
            return index;
        };
        budget = remaining;
    }
    text.len()
}

fn escaped_len(character: char) -> usize {
    match character {
        '"' | '\\' | '\u{8}' | '\t' | '\n' | '\u{c}' | '\r' => 2,
        '\u{0}'..='\u{1f}' => 6,
        _ => character.len_utf8(),
    }
}
