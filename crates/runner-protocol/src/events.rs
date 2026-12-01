//! Events carried in the runner's numbered outbox.

use serde::{Deserialize, Serialize};

use crate::backend_tools::ToolCall;
use crate::extensions::ExtensionEvent;
use crate::files::reports::{FileSnapshot, FilesChanged, FilesUnavailable};
use crate::ids::{CommandId, ThreadId, TurnId};
use crate::optional_reports::{PortsUpdated, SkillsUpdated};
use crate::secrets::SecretRequest;
use crate::stats::StatsUpdated;
use crate::tagged::tagged_enum;
use crate::tool_details::{ToolDetailPart, ToolUpdated};
use crate::turn_events::{
    AssistantCompleted, AssistantDelta, Diagnostic, NoticeRead, ThreadStarted, TurnCompleted,
    TurnContext, TurnFailed, TurnStarted,
};

/// A problem that does not end a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerWarning {
    /// The warning code and message.
    #[serde(flatten)]
    pub diagnostic: Diagnostic,
    /// The related thread, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    /// The related turn, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// The related command, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_id: Option<CommandId>,
}

tagged_enum! {
    /// Events defined by the runner protocol.
    BuiltinEvent with BuiltinEventKind {
        /// An agent process started.
        TurnStarted(TurnStarted) = "turn.started",
        /// The agent is thinking.
        TurnThinking(TurnContext) = "turn.thinking",
        /// A reply has new text.
        AssistantDelta(AssistantDelta) = "assistant.delta",
        /// A reply is complete.
        AssistantCompleted(AssistantCompleted) = "assistant.completed",
        /// A tool started or changed.
        ToolUpdated(ToolUpdated) = "tool.updated",
        /// One part of a long tool detail.
        ToolDetailPart(ToolDetailPart) = "tool.detail.part",
        /// A turn finished or stopped.
        TurnCompleted(TurnCompleted) = "turn.completed",
        /// A turn failed.
        TurnFailed(TurnFailed) = "turn.failed",
        /// A subagent thread started.
        ThreadStarted(ThreadStarted) = "thread.started",
        /// The agent read app notes.
        NoticeRead(NoticeRead) = "notice.read",
        /// One part of a full file report.
        FileSnapshot(FileSnapshot) = "files.snapshot",
        /// A file tree delta.
        FilesChanged(FilesChanged) = "files.changed",
        /// A root's last scan failed.
        FilesUnavailable(FilesUnavailable) = "files.unavailable",
        /// A machine resource sample.
        StatsUpdated(StatsUpdated) = "stats.updated",
        /// A request for a run with secrets.
        SecretRequest(SecretRequest) = "secret.request",
        /// A call to a tool defined by the backend.
        ToolCall(ToolCall) = "tool.call",
        /// The full listening-port report.
        PortsUpdated(PortsUpdated) = "ports.updated",
        /// The full skill report.
        SkillsUpdated(SkillsUpdated) = "skills.updated",
        /// The runner finished sending its first reports.
        RunnerReady = "runner.ready",
        /// A warning that does not end a turn.
        RunnerWarning(RunnerWarning) = "runner.warning",
    }
}

/// The payload of a numbered runner event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Event {
    /// An event defined by the runner protocol.
    Builtin(BuiltinEvent),
    /// An event defined by an active extension.
    Extension(ExtensionEvent),
}
