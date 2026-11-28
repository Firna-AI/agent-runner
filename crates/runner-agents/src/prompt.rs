//! Prompt order, attachment lines, and note associations.

use std::path::PathBuf;

use runner_core::file_service::{AttachmentKind, CodexSkillInput, ResolvedAttachment};
use runner_core::protocol::ids::{MessageId, NoticeId};
use runner_core::{AgentError, AgentInput};
use serde::Serialize;

const ATTACHMENT_INSTRUCTION: &str = "The sender attached these files. Read each file, or the parts of a large file that you need, before you answer.";
const MAX_CODEX_IMAGE_BYTES: u64 = 25_000_000;

pub(crate) struct Prompt {
    pub(crate) parts: Vec<Part>,
    pub(crate) message: Option<MessageId>,
    pub(crate) notes: Vec<NoticeId>,
}

pub(crate) enum Part {
    Text(String),
    Image(PathBuf),
    Skill(CodexSkillInput),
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
    pub(crate) fn build(input: AgentInput) -> Result<Self, AgentError> {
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
        parts.extend(
            input
                .notices
                .iter()
                .map(|note| Part::Text(format!("App note: {}", note.text))),
        );
        Ok(Self {
            parts,
            message: input.message.map(|message| message.id),
            notes: input.notices.into_iter().map(|note| note.id).collect(),
        })
    }
}
