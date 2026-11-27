//! Events about threads, turns, replies, and app notes.

use serde::{Deserialize, Serialize};

use crate::files::reports::TurnChangedFile;
use crate::ids::{DiagnosticCode, MessageId, NoticeId, ThreadId, TurnId};
use crate::turns::{Agent, AgentChoice};
use crate::wire::{Count, Timestamp, True};

/// The thread and turn that an event belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnContext {
    /// The thread of the event.
    pub thread_id: ThreadId,
    /// The turn of the event.
    pub turn_id: TurnId,
}

/// The agent process for a turn started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStarted {
    /// The event's thread and turn.
    #[serde(flatten)]
    pub turn: TurnContext,
    /// The choice for the turn.
    pub choice: AgentChoice,
    /// The messages included at the start.
    pub message_ids: Vec<MessageId>,
    /// When the agent process started.
    pub started_at: Timestamp,
}

/// Text added to one reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantDelta {
    /// The event's thread and turn.
    #[serde(flatten)]
    pub turn: TurnContext,
    /// The identity of the reply.
    pub message_id: MessageId,
    /// The new text.
    pub text: String,
}

/// A whole reply and the input it answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantCompleted {
    /// The event's thread and turn.
    #[serde(flatten)]
    pub turn: TurnContext,
    /// The identity of the reply.
    pub message_id: MessageId,
    /// The complete reply text.
    pub text: String,
    /// The user messages that this reply answers.
    pub user_message_ids: Vec<MessageId>,
}

/// How a turn completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnEndState {
    /// The agent finished the turn.
    Finished,
    /// The runner stopped the turn.
    Stopped,
}

/// An explicit reason why a turn reached its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnEndReason {
    /// The turn reached its background work limit.
    #[serde(rename = "background_work_limit")]
    BackgroundWorkLimit,
}

/// A turn finished or stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCompleted {
    /// The event's thread and turn.
    #[serde(flatten)]
    pub turn: TurnContext,
    /// Whether the turn finished or stopped.
    pub state: TurnEndState,
    /// The turn duration in milliseconds.
    pub duration_ms: Count,
    /// The reported files that changed during the turn.
    pub files: Vec<TurnChangedFile>,
    /// Changed files left out of the list.
    pub omitted_file_count: Count,
    /// The user messages associated with the turn.
    pub user_message_ids: Vec<MessageId>,
    /// Marks a turn whose changed files cannot be determined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_unavailable: Option<True>,
    /// An explicit cause of a finished turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<TurnEndReason>,
}

/// A stable wire code and its human-readable message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    /// The machine-readable code.
    pub code: DiagnosticCode,
    /// The message for the backend.
    pub message: String,
}

/// A turn ended with an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnFailed {
    /// The event's thread and turn.
    #[serde(flatten)]
    pub turn: TurnContext,
    /// The reported cause.
    pub error: Diagnostic,
    /// The turn duration in milliseconds.
    pub duration_ms: Count,
    /// The user messages associated with the turn.
    pub user_message_ids: Vec<MessageId>,
}

/// A subagent started a read-only child thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStarted {
    /// The new child thread.
    pub thread_id: ThreadId,
    /// The parent thread.
    pub parent_thread_id: ThreadId,
    /// The parent turn that started the child.
    pub parent_turn_id: TurnId,
    /// The child thread's agent.
    pub agent: Agent,
    /// A description of the subagent's work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// An agent took in app notes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeRead {
    /// The event's thread and turn.
    #[serde(flatten)]
    pub turn: TurnContext,
    /// The notes that the agent read.
    pub notice_ids: Vec<NoticeId>,
}
