//! Prompt order, attachment lines, and note associations.

use std::path::PathBuf;

use runner_core::file_service::{AttachmentKind, CodexSkillInput, ResolvedAttachment};
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use runner_core::protocol::turns::Notice;
use runner_core::{AgentError, AgentEvent, AgentInput};
use serde::Serialize;

use crate::session::Output;

const ATTACHMENT_INSTRUCTION: &str = "The sender attached these files. Read each file, or the parts of a large file that you need, before you answer.";
const MAX_CODEX_IMAGE_BYTES: u64 = 25_000_000;

pub(crate) struct Prompt {
    pub(crate) parts: Vec<Part>,
    pub(crate) message: Option<MessageId>,
    pub(crate) receipts: Receipts,
}

pub(crate) enum Part {
    Text(String),
    Image(PathBuf),
    Skill(CodexSkillInput),
}

#[derive(Default)]
pub(crate) struct HeldNotices(Vec<(CommandId, Vec<Notice>)>);

impl HeldNotices {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn hold(
        &mut self,
        command: CommandId,
        notices: Vec<Notice>,
        unconsumed: &mut Vec<CommandId>,
    ) {
        unconsumed.push(command.clone());
        self.0.push((command, notices));
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn remove_consumed(&mut self, unconsumed: &[CommandId]) {
        self.0.retain(|(command, _)| unconsumed.contains(command));
    }
}

#[derive(Default)]
pub(crate) struct Receipts(Vec<Receipt>);

struct Receipt {
    command_id: Option<CommandId>,
    notices: Vec<NoticeId>,
}

impl Receipts {
    pub(crate) fn primary_command(&self) -> Option<&CommandId> {
        self.0.last()?.command_id.as_ref()
    }

    pub(crate) fn commands(&self) -> impl Iterator<Item = &CommandId> {
        self.0
            .iter()
            .filter_map(|receipt| receipt.command_id.as_ref())
    }

    pub(crate) fn consume(&mut self, unconsumed: &mut Vec<CommandId>, output: &Output) {
        for Receipt {
            command_id,
            notices,
        } in self.0.drain(..)
        {
            if let Some(command) = &command_id {
                unconsumed.retain(|id| id != command);
            }
            if command_id.is_some() || !notices.is_empty() {
                output.send(AgentEvent::InputConsumed {
                    command_id,
                    notices,
                });
            }
        }
    }
}

impl Prompt {
    pub(crate) fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(text.as_str()),
                Part::Image(_) | Part::Skill(_) => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Attachment {
    path: PathBuf,
    name: String,
    media_type: String,
    size_bytes: u64,
    #[serde(skip)]
    kind: AttachmentKind,
}

impl From<ResolvedAttachment> for Attachment {
    fn from(file: ResolvedAttachment) -> Self {
        Self {
            path: file.path,
            name: file.name,
            media_type: file.media_type,
            size_bytes: file.size_bytes.get(),
            kind: file.kind,
        }
    }
}

impl Prompt {
    pub(crate) fn build(
        input: AgentInput,
        command_id: Option<CommandId>,
        held: &HeldNotices,
    ) -> Result<Self, AgentError> {
        let mut parts = input
            .message
            .as_ref()
            .map(|message| vec![Part::Text(message.text.clone())])
            .unwrap_or_default();
        if let Some(skills) = input.codex_skills {
            parts.extend(skills.into_iter().map(Part::Skill));
        }
        if !input.attachments.is_empty() {
            parts.push(Part::Text(ATTACHMENT_INSTRUCTION.to_owned()));
            for file in input.attachments.into_iter().map(Attachment::from) {
                let description = serde_json::to_string(&file).or(Err(AgentError::Failed))?;
                parts.push(Part::Text(format!("Attached file: {description}")));
                if file.kind == AttachmentKind::CodexImage
                    && file.size_bytes <= MAX_CODEX_IMAGE_BYTES
                {
                    parts.push(Part::Image(file.path));
                }
            }
        }
        let mut receipts = Vec::with_capacity(held.0.len() + 1);
        for (id, notices) in &held.0 {
            receipts.push(append_notices(&mut parts, Some(id.clone()), notices));
        }
        receipts.push(append_notices(&mut parts, command_id, &input.notices));
        Ok(Self {
            parts,
            message: input.message.map(|message| message.id),
            receipts: Receipts(receipts),
        })
    }
}

fn append_notices(
    parts: &mut Vec<Part>,
    command_id: Option<CommandId>,
    notices: &[Notice],
) -> Receipt {
    let notices = notices
        .iter()
        .map(|note| {
            parts.push(Part::Text(format!("App note: {}", note.text)));
            note.id.clone()
        })
        .collect();
    Receipt {
        command_id,
        notices,
    }
}
