//! Byte limits and prospective envelope sizing before an event is numbered.

use crate::codec::encoded_size;
use crate::envelope::{EventEnvelope, EventHeader};
use crate::error::{Error, SizeKind};
use crate::events::{BuiltinEvent, Event};
use crate::wire::{Count, PositiveCount};

/// Maximum bytes in one transport message.
pub const MAX_TRANSPORT_BYTES: usize = 8_388_608;
/// Maximum bytes in one numbered event envelope.
pub const MAX_EVENT_BYTES: usize = 1_048_576;
/// Maximum bytes in one command.
pub const MAX_COMMAND_BYTES: usize = 1_048_576;
/// Maximum filtered UTF-8 bytes in one tool detail before JSON escaping.
pub const MAX_TOOL_DETAIL_BYTES: usize = 4_194_304;
/// Maximum compact JSON bytes in a file report event, excluding its envelope.
pub const MAX_FILE_EVENT_BYTES: usize = 262_144;
/// Maximum entries in a full file tree.
pub const MAX_TREE_ENTRIES: usize = 50_000;
/// Maximum context folder entries reserved room in a full tree.
pub const MAX_CONTEXT_ENTRIES: usize = 5_000;
/// Maximum file entries in a full changes report.
pub const MAX_CHANGES_FILES: usize = 1_000;
/// Maximum operations in one file tree delta.
pub const MAX_TREE_DELTA_CHANGES: usize = 512;
/// Maximum changed files reported for one completed turn.
pub const MAX_TURN_CHANGED_FILES: usize = 200;
/// Maximum compact JSON bytes in a completed turn's changed-files array.
pub const MAX_TURN_FILES_BYTES: usize = 262_144;
/// Maximum decoded bytes in one attachment part.
pub const MAX_ATTACHMENT_PART_BYTES: usize = 524_288;
/// Maximum bytes of a file read, either diff version, or a diff patch.
pub const MAX_FILE_CONTENT_BYTES: usize = 5_242_880;
/// Maximum compact JSON bytes in a ports or skills report.
pub const MAX_OPTIONAL_REPORT_BYTES: usize = 524_288;
/// Maximum ports per report.
pub const MAX_PORTS: usize = 64;
/// Maximum reported skills per agent.
pub const MAX_SKILLS_PER_AGENT: usize = 200;
/// Maximum length of a reported skill name, in Unicode scalar values.
pub const MAX_SKILL_NAME_CHARS: usize = 256;
/// Maximum description length per reported skill, in Unicode scalar values.
pub const MAX_SKILL_DESCRIPTION_CHARS: usize = 4_096;
/// Maximum skill file bytes.
pub const MAX_SKILL_CONTENT_BYTES: usize = 1_048_576;

/// Check an event at its proposed position without allocating an outbox number.
///
/// The header must match what the outbox will ultimately write because its
/// fields contribute to the compact JSON size.
pub fn check_event_size(header: &EventHeader, event: &Event) -> Result<(), Error> {
    check_size(SizeKind::Event, envelope_size(header, event)?)?;
    check_event_payload(event, None)
}

pub(crate) fn envelope_size<T: serde::Serialize>(
    header: &EventHeader,
    event: &T,
) -> Result<usize, Error> {
    encoded_size(&EventEnvelope {
        header: header.clone(),
        event,
    })
}

pub(crate) fn check_event_payload(
    event: &Event,
    received_size: Option<usize>,
) -> Result<(), Error> {
    match event {
        Event::Builtin(
            BuiltinEvent::FileSnapshot(_)
            | BuiltinEvent::FilesChanged(_)
            | BuiltinEvent::FilesUnavailable(_),
        ) => {
            let size = match received_size {
                Some(size) => size,
                None => encoded_size(event)?,
            };
            check_size(SizeKind::FileEvent, size)
        }
        Event::Builtin(BuiltinEvent::ToolUpdated(update)) => {
            if let Some(detail) = &update.tool.detail {
                check_size(SizeKind::ToolDetail, detail.len())?;
            } else if update.tool.omitted_detail_bytes != Count::ZERO {
                return Err(Error::InvalidToolDetail);
            }
            Ok(())
        }
        Event::Builtin(BuiltinEvent::ToolDetailPart(part)) => {
            match (&part.tool, part.part_number == PositiveCount::ONE) {
                (Some(tool), true) if tool.detail.is_none() && tool.id == part.tool_id => Ok(()),
                (None, false) => Ok(()),
                _ => Err(Error::InvalidToolDetail),
            }
        }
        _ => Ok(()),
    }
}

pub(crate) fn check_size(kind: SizeKind, size: usize) -> Result<(), Error> {
    let limit = match kind {
        SizeKind::Transport => MAX_TRANSPORT_BYTES,
        SizeKind::Command => MAX_COMMAND_BYTES,
        SizeKind::Event => MAX_EVENT_BYTES,
        SizeKind::FileEvent => MAX_FILE_EVENT_BYTES,
        SizeKind::OptionalReport => MAX_OPTIONAL_REPORT_BYTES,
        SizeKind::ToolDetail => MAX_TOOL_DETAIL_BYTES,
    };
    if size > limit {
        Err(Error::TooLarge { kind, size, limit })
    } else {
        Ok(())
    }
}
