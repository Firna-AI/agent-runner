//! File content and diff requests and replies.

use serde::{Deserialize, Serialize};

use crate::ids::{CommandId, RootId};
use crate::wire::{Count, False, True};

/// A request for the contents of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRead {
    /// The command identity.
    pub command_id: CommandId,
    /// The root that contains the file.
    pub root_id: RootId,
    /// The real path relative to the root.
    pub path: String,
    /// The maximum file bytes requested.
    pub max_bytes: Count,
}

/// A request for the diff of one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    /// The command identity.
    pub command_id: CommandId,
    /// The root that contains the file.
    pub root_id: RootId,
    /// The real path relative to the root.
    pub path: String,
    /// An optional override for the base branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
}

/// The representation of the file content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileEncoding {
    /// UTF-8 text.
    #[serde(rename = "utf-8")]
    Utf8,
    /// The bytes encoded as base64.
    #[serde(rename = "base64")]
    Base64,
}

/// A file returned from a read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileContent {
    /// The real path relative to the root.
    pub path: String,
    /// The masked display path when different.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_path: Option<String>,
    /// The file's media type.
    pub media_type: String,
    /// The file size before encoding.
    pub size_bytes: Count,
    /// The file content encoding.
    pub encoding: FileEncoding,
    /// The encoded file content.
    pub content: String,
}

/// A diff returned from a read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffContent {
    /// The real path relative to the root.
    pub path: String,
    /// The masked display path when different.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_path: Option<String>,
    /// The real base branch, or null when none is configured.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub base_branch: Option<String>,
    /// The masked base branch when different.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_base_branch: Option<String>,
    /// The old text, or null when unavailable.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub old_content: Option<String>,
    /// The new text, or null when unavailable.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub new_content: Option<String>,
    /// The patch text.
    pub patch: String,
    /// Whether the diff is for a binary file.
    pub binary: bool,
}

/// An error reading a file or a diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all_fields = "camelCase")]
pub enum FileError {
    /// The path does not exist.
    #[serde(rename = "file_not_found")]
    NotFound {
        /// The error text.
        message: String,
    },
    /// The path or the diff cannot be read.
    #[serde(rename = "file_unavailable")]
    Unavailable {
        /// The error text.
        message: String,
    },
    /// The data exceeds a byte limit.
    #[serde(rename = "file_too_large")]
    TooLarge {
        /// The error text.
        message: String,
        /// The size of the data.
        size_bytes: Count,
        /// The effective limit.
        limit_bytes: Count,
    },
}

/// The outcome of a file read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FileReadOutcome {
    /// The file was read.
    Success {
        /// Always true.
        ok: True,
        /// The file that was read.
        file: FileContent,
    },
    /// The file could not be read.
    Failure {
        /// Always false.
        ok: False,
        /// The read error.
        error: FileError,
    },
}

/// The outcome of a file diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FileDiffOutcome {
    /// The diff was read.
    Success {
        /// Always true.
        ok: True,
        /// The diff that was read.
        diff: DiffContent,
    },
    /// The diff could not be read.
    Failure {
        /// Always false.
        ok: False,
        /// The diff error.
        error: FileError,
    },
}

/// The reply to a file read command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReadReply {
    /// The ID of the command this reply answers.
    pub command_id: CommandId,
    /// The read outcome.
    pub result: FileReadOutcome,
}

/// The reply to a file diff command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiffReply {
    /// The ID of the command this reply answers.
    pub command_id: CommandId,
    /// The diff outcome.
    pub result: FileDiffOutcome,
}
