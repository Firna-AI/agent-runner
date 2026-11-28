//! The stream-json frames used by the pinned Claude program.

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Frame {
    ControlRequest {
        request_id: String,
        request: Control,
    },
    ControlResponse {
        response: ControlResponse,
    },
    System(System),
    StreamEvent {
        event: Partial,
        #[serde(flatten)]
        route: Route,
        #[serde(flatten)]
        input: InputIds,
    },
    Assistant {
        message: Assistant,
        error: Option<String>,
        #[serde(rename = "isSynthetic", default)]
        synthetic: bool,
        #[serde(flatten)]
        route: Route,
        #[serde(flatten)]
        input: InputIds,
    },
    User {
        message: User,
        #[serde(flatten)]
        route: Route,
    },
    Result(ResultFrame),
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub(super) enum Control {
    HookCallback {
        callback_id: String,
        input: HookInput,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct HookInput {
    pub(super) hook_event_name: String,
    pub(super) agent_id: Option<String>,
    #[serde(default)]
    pub(super) background_tasks: Vec<HookTask>,
    #[serde(default)]
    pub(super) session_crons: Vec<Cron>,
}

#[derive(Deserialize)]
pub(super) struct HookTask {
    pub(super) id: String,
    pub(super) description: String,
    pub(super) status: String,
}

#[derive(Deserialize)]
pub(super) struct Cron {
    pub(super) id: String,
    pub(super) schedule: String,
    pub(super) prompt: String,
}

#[derive(Deserialize)]
pub(super) struct ControlResponse {
    pub(super) request_id: String,
    pub(super) subtype: String,
    pub(super) response: Option<ControlPayload>,
}

#[derive(Default, Deserialize)]
pub(super) struct ControlPayload {
    #[serde(default)]
    pub(super) still_queued: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub(super) enum System {
    Init {
        session_id: String,
    },
    ThinkingTokens,
    SessionStateChanged {
        state: String,
    },
    BackgroundTasksChanged {
        tasks: Vec<Task>,
    },
    TaskStarted(Task),
    TaskNotification {
        task_id: String,
        run_id: Option<String>,
        status: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct Task {
    pub(super) task_id: String,
    pub(super) tool_use_id: Option<String>,
    pub(super) run_id: Option<String>,
    pub(super) task_type: Option<String>,
    pub(super) subagent_type: Option<String>,
    pub(super) parent_task_id: Option<String>,
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) ambient: bool,
}

#[derive(Deserialize)]
pub(super) struct Assistant {
    pub(super) id: String,
    pub(super) model: Option<String>,
    pub(super) content: Vec<Block>,
}

#[derive(Deserialize)]
pub(super) struct User {
    pub(super) content: UserContent,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum UserContent {
    Blocks(Vec<Block>),
    Other(IgnoredAny),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Block {
    Text {
        text: String,
    },
    Thinking,
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        #[serde(default)]
        is_error: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Partial {
    MessageStart {
        message: MessageStart,
    },
    ContentBlockStart {
        index: usize,
        content_block: Block,
    },
    ContentBlockDelta {
        index: usize,
        delta: Delta,
    },
    MessageStop,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct MessageStart {
    pub(super) id: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Delta {
    #[serde(rename = "text_delta")]
    Text { text: String },
    #[serde(rename = "thinking_delta")]
    Thinking,
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
pub(super) struct Route {
    pub(super) agent_id: Option<String>,
    pub(super) parent_tool_use_id: Option<String>,
}

impl Route {
    pub(super) fn is_root(&self) -> bool {
        self.agent_id.is_none() && self.parent_tool_use_id.is_none()
    }
}

#[derive(Default, Deserialize)]
pub(super) struct InputIds {
    #[serde(default)]
    user_message_uuids: Vec<String>,
    user_message_uuid: Option<String>,
}

impl InputIds {
    pub(super) fn ids(&self) -> &[String] {
        if self.user_message_uuids.is_empty() {
            self.user_message_uuid.as_slice()
        } else {
            &self.user_message_uuids
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Origin {
    pub(super) kind: String,
}

#[derive(Deserialize)]
pub(super) struct ResultFrame {
    pub(super) subtype: String,
    #[serde(default)]
    pub(super) is_error: bool,
    #[serde(default)]
    pub(super) errors: Vec<String>,
    pub(super) result: Option<String>,
    pub(super) origin: Option<Origin>,
    #[serde(flatten)]
    pub(super) input: InputIds,
}
