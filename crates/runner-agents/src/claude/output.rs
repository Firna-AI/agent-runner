//! Assemble Claude's content blocks and correlate tool calls with results.

use std::collections::{BTreeMap, BTreeSet};

use runner_core::ReplyOutput;
use runner_core::protocol::ids::{MessageId, ToolId};
use runner_core::protocol::tool_details::{AgentTool, ToolKind, ToolState};
use runner_core::protocol::wire::Count;
use serde_json::Value;

use crate::session::ReplySink;

use super::wire::{Assistant, Block, Delta, Partial};

#[derive(Default)]
pub(super) struct Replies {
    current: Option<Message>,
    last: Option<Completion>,
    finished: BTreeSet<MessageId>,
    tools: BTreeMap<String, AgentTool>,
}

struct Message {
    id: MessageId,
    blocks: BTreeMap<usize, String>,
    index: Option<usize>,
    full_blocks: usize,
    answers: Vec<MessageId>,
}

struct Completion {
    id: MessageId,
    text: String,
    answers: Vec<MessageId>,
}

impl Replies {
    pub(super) fn partial(
        &mut self,
        frame: Partial,
        answers: &[MessageId],
        output: &ReplySink<'_>,
    ) {
        match frame {
            Partial::MessageStart { message } => self.start(message.id, answers, output),
            Partial::ContentBlockStart {
                index,
                content_block,
            } => {
                if let Some(current) = &mut self.current {
                    current.index = Some(index);
                }
                if let Block::Text { text } = content_block {
                    self.text(index, text, answers, output);
                }
            }
            Partial::ContentBlockDelta {
                index,
                delta: Delta::Text { text },
            } => self.text(index, text, answers, output),
            Partial::ContentBlockDelta {
                delta: Delta::Thinking,
                ..
            } => output.send(ReplyOutput::Thinking),
            Partial::MessageStop => self.finish(output),
            _ => {}
        }
    }

    pub(super) fn assistant(
        &mut self,
        frame: Assistant,
        answers: &[MessageId],
        output: &ReplySink<'_>,
    ) {
        let id = frame.id.clone();
        self.start(frame.id, answers, output);
        let size = frame.content.len();
        let first = self.current.as_ref().map_or(0, |message| {
            if size == 1 {
                message.index.unwrap_or(message.full_blocks)
            } else {
                message.full_blocks
            }
        });
        for (offset, block) in frame.content.into_iter().enumerate() {
            match block {
                Block::Text { text } => {
                    if let Some(message) = &mut self.current
                        && message.id.as_str() == id
                        && !synthetic(&text)
                    {
                        message.blocks.insert(first + offset, text);
                    }
                }
                Block::Thinking => output.send(ReplyOutput::Thinking),
                Block::ToolUse { id, name, input } => self.tool(id, name, input, output),
                _ => {}
            }
        }
        if let Some(message) = &mut self.current
            && message.id.as_str() == id
        {
            message.full_blocks = message.full_blocks.max(first + size);
        }
    }

    fn start(&mut self, id: String, answers: &[MessageId], output: &ReplySink<'_>) {
        let Ok(id) = MessageId::new(id) else {
            return;
        };
        if self.finished.contains(&id) {
            return;
        }
        if self
            .current
            .as_ref()
            .is_some_and(|message| message.id == id)
        {
            if let Some(message) = &mut self.current
                && !answers.is_empty()
            {
                message.answers = answers.to_vec();
            }
            return;
        }
        self.finish(output);
        self.current = Some(Message {
            id,
            blocks: BTreeMap::new(),
            index: None,
            full_blocks: 0,
            answers: answers.to_vec(),
        });
    }

    fn text(&mut self, index: usize, text: String, answers: &[MessageId], output: &ReplySink<'_>) {
        if let Some(message) = &mut self.current
            && !text.is_empty()
            && !synthetic(&text)
        {
            message.blocks.entry(index).or_default().push_str(&text);
            if !answers.is_empty() {
                message.answers = answers.to_vec();
            }
            output.send(ReplyOutput::Delta {
                id: message.id.clone(),
                text,
            });
        }
    }

    pub(super) fn finish(&mut self, output: &ReplySink<'_>) {
        if let Some(message) = self.current.take() {
            self.finished.insert(message.id.clone());
            let text: String = message.blocks.into_values().collect();
            if !text.is_empty() && !synthetic(&text) {
                self.emit_last(&[], output);
                self.last = Some(Completion {
                    id: message.id,
                    text,
                    answers: message.answers,
                });
                if !output.is_parent() {
                    self.emit_last(&[], output);
                }
            }
        }
    }

    pub(super) fn result(&mut self, answers: &[MessageId], output: &ReplySink<'_>) {
        self.finish(output);
        self.emit_last(answers, output);
    }

    pub(super) fn emit_last(&mut self, answers: &[MessageId], output: &ReplySink<'_>) {
        if let Some(last) = self.last.take() {
            output.send(ReplyOutput::Completed {
                id: last.id,
                text: last.text,
                answers: if answers.is_empty() {
                    last.answers
                } else {
                    answers.to_vec()
                },
            });
        }
    }

    pub(super) fn tool_result(&mut self, id: &str, failed: bool, output: &ReplySink<'_>) {
        self.finish(output);
        if let Some(mut tool) = self.tools.remove(id) {
            tool.state = if failed {
                ToolState::Failed
            } else {
                ToolState::Done
            };
            output.send(ReplyOutput::Tool(tool));
        }
    }

    fn tool(&mut self, id: String, name: String, input: Value, output: &ReplySink<'_>) {
        let Ok(tool_id) = ToolId::new(id.clone()) else {
            return;
        };
        let kind = match name.as_str() {
            "Read" => ToolKind::Read,
            "Glob" | "Grep" | "WebSearch" => ToolKind::Search,
            "Write" => ToolKind::Create,
            "Edit" | "MultiEdit" | "NotebookEdit" => ToolKind::Edit,
            "Bash" | "Agent" | "Task" => ToolKind::Run,
            name if name.contains("computer") || name.contains("browser") => ToolKind::Computer,
            _ => ToolKind::Other,
        };
        let target = ["file_path", "path", "command", "pattern", "query", "url"]
            .into_iter()
            .find_map(|key| input.get(key)?.as_str())
            .unwrap_or(&name)
            .to_owned();
        let tool = AgentTool {
            id: tool_id,
            name,
            kind,
            target,
            detail: Some(input.to_string()),
            omitted_detail_bytes: Count::ZERO,
            state: ToolState::Running,
        };
        self.tools.insert(id, tool.clone());
        output.send(ReplyOutput::Tool(tool));
    }
}

fn synthetic(value: &str) -> bool {
    matches!(
        value.trim(),
        "[Request interrupted by user]" | "[Request interrupted by user for tool use]"
    )
}
