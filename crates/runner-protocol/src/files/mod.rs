//! File report, read, diff, and attachment wire types.

pub mod reads;
pub mod reports;

use serde::{Deserialize, Serialize};

use crate::ids::{AttachmentId, CommandId, ThreadId};
use crate::wire::{Count, PositiveCount};

/// Upload one part of a file attached to a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentPut {
    /// The command identity.
    pub command_id: CommandId,
    /// The thread that receives the file.
    pub thread_id: ThreadId,
    /// The file's attachment ID.
    pub attachment_id: AttachmentId,
    /// The file name as supplied by the caller.
    pub name: String,
    /// The media type of the attached file.
    pub media_type: String,
    /// The full size of the file, in bytes.
    pub size_bytes: Count,
    /// The one-based part number.
    pub part_number: PositiveCount,
    /// The number of parts in the file.
    pub part_count: PositiveCount,
    /// The part's bytes in base64.
    pub data: String,
}
