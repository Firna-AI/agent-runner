//! File command, agent input, and background report interfaces for hosts.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use runner_protocol::files::AttachmentPut;
use runner_protocol::files::reads::{FileDiff, FileError, FileRead};
use runner_protocol::files::reports::{RefreshReport, TreeReport};
use runner_protocol::ids::{AttachmentId, RootId, ThreadId};
use runner_protocol::optional_reports::{SkillError, SkillErrorCode, SkillRead};
use runner_protocol::turns::Agent;
use runner_protocol::wire::Count;

use crate::error::ServiceError;
use crate::settings::RootSettings;

pub(crate) const STATE_STAGING_PREFIX: &str = ".runner-state-";

/// Whether a notification is for the runner's state file, lock, or temporary replacement.
pub fn is_state_notification(state: &Path, path: &Path) -> bool {
    if path == state {
        return true;
    }
    let (Some(state_name), Some(name)) = (state.file_name(), path.file_name()) else {
        return false;
    };
    if path.parent() != state.parent() {
        return false;
    }
    name.as_encoded_bytes().strip_suffix(b".lock") == Some(state_name.as_encoded_bytes())
        || name
            .as_encoded_bytes()
            .starts_with(STATE_STAGING_PREFIX.as_bytes())
}

/// A resolved attachment's role in provider input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentKind {
    /// The driver supplies the file path and metadata in the prompt.
    File,
    /// The driver can also supply the file as Codex image input.
    CodexImage,
}

/// A complete attachment in the configured attachment store.
#[derive(Clone)]
pub struct ResolvedAttachment {
    /// The file's absolute path.
    pub path: PathBuf,
    /// The user-provided file name.
    pub name: String,
    /// The declared media type.
    pub media_type: String,
    /// The verified file size.
    pub size_bytes: Count,
    /// Whether to also send image input to Codex.
    pub kind: AttachmentKind,
}

/// A skill named in a Codex message.
#[derive(Clone)]
pub struct CodexSkillInput {
    /// The skill name.
    pub name: String,
    /// The absolute path to the skill's `SKILL.md`.
    pub path: PathBuf,
}

/// File bytes captured before the runner masks and encodes the reply.
pub struct CapturedFile {
    /// The requested path relative to the root.
    pub path: String,
    /// The file's media type.
    pub media_type: String,
    /// The captured bytes.
    pub bytes: Vec<u8>,
}

/// Git file versions and patch before filtering or wire encoding.
pub struct CapturedDiff {
    /// The requested path relative to the root.
    pub path: String,
    /// The comparison branch, when one applies.
    pub base_branch: Option<String>,
    /// The old file version, when it exists.
    pub old: Option<Vec<u8>>,
    /// The new file version, when it exists.
    pub new: Option<Vec<u8>>,
    /// The patch and the locations of its source lines.
    pub patch: CapturedPatch,
}

/// A rendered patch with byte offsets into the captured file versions.
#[derive(Default)]
pub struct CapturedPatch {
    /// The unfiltered patch bytes.
    pub bytes: Vec<u8>,
    /// Patch ranges that may contain file contents.
    pub lines: Vec<PatchLine>,
}

/// A range of patch text copied from a file version.
pub enum PatchLine {
    /// A hunk line with offsets into the old and new file versions.
    Source {
        /// The content range in the patch, excluding its prefix and line ending.
        range: Range<usize>,
        /// The byte offset of the line in the old file, when present.
        old: Option<usize>,
        /// The byte offset of the line in the new file, when present.
        new: Option<usize>,
    },
    /// A label inferred by Git from source lines preceding the hunk.
    HunkLabel(Range<usize>),
}

/// An internal view of the readable target of a reported path.
#[derive(PartialEq, Eq)]
pub struct FileFingerprint {
    /// The target's device number.
    pub device: u64,
    /// The target's inode number.
    pub inode: u64,
    /// The target's byte size.
    pub size: i64,
    /// The target's inode change time in seconds and nanoseconds.
    pub change_time: (i64, i64),
}

/// The selected tree and the inputs to its file and diff views.
pub struct TreeCapture {
    /// Entries and the count omitted by the scan's selection.
    pub report: TreeReport,
    /// The fingerprint of each reported path that reads a file.
    pub fingerprints: BTreeMap<String, FileFingerprint>,
    /// The old Git object's identity for each changed path with a base version.
    pub old_blobs: BTreeMap<String, String>,
}

/// Which reports to capture under the connection's negotiated capabilities.
#[derive(Clone, Copy)]
pub enum ReportKind<'a> {
    /// Initial root and optional reports.
    Full,
    /// The report explicitly requested by the backend.
    Refresh(&'a RefreshReport),
    /// A periodic or change-driven optional report.
    Optional(&'a RefreshReport),
    /// The tree and changes reports for the watched root.
    Watch,
}

impl<'a> ReportKind<'a> {
    /// The requested report for captures that select a single report.
    pub fn target(self) -> Option<&'a RefreshReport> {
        match self {
            Self::Refresh(report) | Self::Optional(report) => Some(report),
            Self::Full | Self::Watch => None,
        }
    }
}

/// A capture to refresh in the order of other file reports.
pub enum FileUpdate {
    /// A change to a configured root.
    Root {
        /// The affected root.
        root_id: RootId,
        /// Paths whose content changed. `None` requests a full rescan.
        paths: Option<Vec<String>>,
    },
    /// The stable listening-port list changed.
    Ports,
    /// The visible skills changed.
    Skills,
    /// A watch or setup failure to announce on the connection.
    Warning(FileWarning),
}

/// File service diagnostics with no unfiltered host data.
#[derive(Clone)]
pub enum FileWarning {
    /// A root will be scanned on an interval because its native watch failed.
    WatchUnavailable(RootId),
    /// A step of context folder setup failed.
    ContextUnavailable,
    /// The optional organization skill repository could not be copied.
    OrgSkillsUnavailable,
}

/// File service notifications. Cancelling `next` leaves pending work readable.
#[async_trait]
pub trait FileUpdates: Send {
    /// Wait for the next notification, or return `None` when the source ends.
    async fn next(&mut self) -> Option<FileUpdate>;
}

/// Operations independent of snapshot capture and turn checkpoints.
#[async_trait]
pub trait FileOperations: Send + Sync {
    /// Read a file in the specified root.
    async fn read(
        &self,
        _root: &RootSettings,
        _request: &FileRead,
    ) -> Result<CapturedFile, FileError> {
        Err(unavailable_file())
    }

    /// Read one Git diff in the specified root.
    async fn diff(
        &self,
        _root: &RootSettings,
        _request: &FileDiff,
    ) -> Result<CapturedDiff, FileError> {
        Err(unavailable_file())
    }

    /// Accept one attachment part. Calls are ordered with that thread's messages.
    async fn attachment_put(&self, _part: AttachmentPut) -> Result<(), ServiceError> {
        Err(ServiceError)
    }

    /// Resolve each attachment in the message, or fail if any is missing.
    async fn attachments(
        &self,
        _thread: &ThreadId,
        _ids: &[AttachmentId],
    ) -> Result<Vec<ResolvedAttachment>, ServiceError> {
        Err(ServiceError)
    }

    /// Read the text of a skill available to the requested agent.
    async fn skill_read(&self, _request: &SkillRead) -> Result<String, SkillError> {
        Err(SkillError {
            code: SkillErrorCode::Unavailable,
            message: "The skill is unavailable.".into(),
        })
    }

    /// Capture the skill paths that a turn can use.
    async fn turn_skills(&self, _agent: Agent) -> Option<Box<dyn TurnSkills>> {
        None
    }

    /// Subscribe to changes and setup warnings. A runtime subscribes once.
    fn updates(&self) -> Option<Box<dyn FileUpdates>> {
        None
    }
}

/// Skill paths retained while a turn is using them.
pub trait TurnSkills: Send + Sync {
    /// An optional additional Claude discovery root for the turn.
    fn discovery_directory(&self) -> Option<&Path> {
        None
    }

    /// Find distinct Codex skills invoked in the message text.
    fn codex_inputs(&self, message: &str) -> Vec<CodexSkillInput>;
}

/// Configuration for copying a public organization skill repository.
#[derive(Clone, Default, serde::Deserialize)]
pub struct OrgSkillsSettings {
    /// Anonymous HTTPS URL of a public Git repository.
    pub repository: Option<String>,
    /// Allow inline shell commands in the Claude skill view.
    #[serde(default)]
    pub trusted: bool,
}

pub(crate) struct NoFileOperations;

#[async_trait]
impl FileOperations for NoFileOperations {}

pub(crate) fn unavailable_file() -> FileError {
    FileError::Unavailable {
        message: "The file is unavailable.".to_owned(),
    }
}

pub(crate) fn mask_ranges(source: &[u8], ranges: Vec<Range<usize>>) -> String {
    let mut shown = Vec::with_capacity(source.len());
    let mut ranges = ranges.into_iter().peekable();
    let mut written = 0;
    while let Some(mut range) = ranges.next() {
        while let Some(next) = ranges.next_if(|next| next.start < range.end) {
            range.end = range.end.max(next.end);
        }
        shown.extend_from_slice(&source[written..range.start]);
        shown.extend_from_slice(b"[redacted]");
        written = range.end;
    }
    shown.extend_from_slice(&source[written..]);
    String::from_utf8_lossy(&shown).into_owned()
}
