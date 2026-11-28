//! Map App Server tool items to provider-independent tool updates.

use runner_core::protocol::ids::ToolId;
use runner_core::protocol::tool_details::{AgentTool, ToolKind, ToolState};
use runner_core::protocol::wire::Count;
use serde_json::json;

use super::wire::notifications::{
    CollabAgentToolCallStatus, CommandExecutionStatus, DynamicToolCallStatus, McpToolCallStatus,
    PatchApplyStatus, ThreadItem,
};

pub(super) fn item(item: ThreadItem, completed: bool) -> Option<AgentTool> {
    let (id, name, kind, target, detail, state) = match item {
        ThreadItem::CommandExecution {
            id,
            command,
            status,
            aggregated_output,
        } => (
            id,
            "commandExecution".into(),
            ToolKind::Run,
            command,
            aggregated_output,
            match status {
                CommandExecutionStatus::InProgress => ToolState::Running,
                CommandExecutionStatus::Completed => ToolState::Done,
                CommandExecutionStatus::Failed => ToolState::Failed,
                CommandExecutionStatus::Declined => ToolState::Stopped,
            },
        ),
        ThreadItem::FileChange {
            id,
            status,
            changes,
        } => (
            id,
            "fileChange".into(),
            ToolKind::Edit,
            changes
                .first()
                .and_then(|change| change.get("path")?.as_str())
                .unwrap_or("Files")
                .to_owned(),
            Some(json!(changes).to_string()),
            match status {
                PatchApplyStatus::InProgress => ToolState::Running,
                PatchApplyStatus::Completed => ToolState::Done,
                PatchApplyStatus::Failed => ToolState::Failed,
                PatchApplyStatus::Declined => ToolState::Stopped,
            },
        ),
        ThreadItem::McpToolCall {
            id,
            server,
            tool,
            status,
            arguments,
            result,
            error,
        } => (
            id,
            format!("{server}:{tool}"),
            if tool.contains("computer") || tool.contains("browser") {
                ToolKind::Computer
            } else {
                ToolKind::Other
            },
            tool,
            Some(json!({"arguments":arguments,"result":result,"error":error}).to_string()),
            match status {
                McpToolCallStatus::InProgress => ToolState::Running,
                McpToolCallStatus::Completed => ToolState::Done,
                McpToolCallStatus::Failed => ToolState::Failed,
            },
        ),
        ThreadItem::DynamicToolCall {
            id,
            tool,
            status,
            arguments,
            content_items,
        } => (
            id,
            tool.clone(),
            ToolKind::Other,
            tool,
            Some(json!({"arguments":arguments,"contentItems":content_items}).to_string()),
            match status {
                DynamicToolCallStatus::InProgress => ToolState::Running,
                DynamicToolCallStatus::Completed => ToolState::Done,
                DynamicToolCallStatus::Failed => ToolState::Failed,
            },
        ),
        ThreadItem::WebSearch { id, query } => (
            id,
            "webSearch".into(),
            ToolKind::Search,
            query,
            None,
            if completed {
                ToolState::Done
            } else {
                ToolState::Running
            },
        ),
        ThreadItem::CollabAgentToolCall {
            id, prompt, status, ..
        } => (
            id,
            "collabAgentToolCall".into(),
            ToolKind::Run,
            "Subagent".into(),
            prompt,
            match status {
                CollabAgentToolCallStatus::InProgress => ToolState::Running,
                CollabAgentToolCallStatus::Completed => ToolState::Done,
                CollabAgentToolCallStatus::Failed => ToolState::Failed,
                CollabAgentToolCallStatus::Interrupted => ToolState::Stopped,
            },
        ),
        _ => return None,
    };
    Some(AgentTool {
        id: ToolId::new(id).ok()?,
        name,
        kind,
        target,
        detail,
        state,
        omitted_detail_bytes: Count::ZERO,
    })
}
