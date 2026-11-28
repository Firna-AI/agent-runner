//! Prompt order, attachment lines, and note associations.

use std::path::PathBuf;

use runner_core::file_service::{AttachmentKind, CodexSkillInput, ResolvedAttachment};
use runner_core::protocol::ids::{AttachmentId, MessageId, NoticeId};
use runner_core::{AgentError, AgentInput};
use serde::Serialize;
use tokio::fs;

const ATTACHMENT_INSTRUCTION: &str = "The sender attached these files. Read each file, or the parts of a large file that you need, before you answer.";
const MAX_CODEX_IMAGE_BYTES: u64 = 25_000_000;

#[derive(Clone)]
pub(crate) struct Prompts {
    pub(crate) directory: Option<PathBuf>,
}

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

impl Prompts {
    pub(crate) async fn build(&self, input: AgentInput) -> Result<Prompt, AgentError> {
        let mut parts = input
            .message
            .as_ref()
            .map(|message| vec![Part::Text(message.text.clone())])
            .unwrap_or_default();
        if let Some(skills) = input.codex_skills {
            parts.extend(skills.into_iter().map(Part::Skill));
        }
        let files = match input.resolved_attachments {
            Some(files) => files.into_iter().map(Attachment::from).collect(),
            None => {
                let mut files = Vec::with_capacity(input.attachments.len());
                for id in &input.attachments {
                    files.push(self.attachment(id).await?);
                }
                files
            }
        };
        if !files.is_empty() {
            parts.push(Part::Text(ATTACHMENT_INSTRUCTION.to_owned()));
            for file in files {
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
        Ok(Prompt {
            parts,
            message: input.message.map(|message| message.id),
            notes: input.notices.into_iter().map(|note| note.id).collect(),
        })
    }

    async fn attachment(&self, id: &AttachmentId) -> Result<Attachment, AgentError> {
        let id = id.as_str();
        if !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(AgentError::Failed);
        }
        let directory = self.directory.as_ref().ok_or(AgentError::Failed)?.join(id);
        if !fs::symlink_metadata(&directory)
            .await
            .or(Err(AgentError::Failed))?
            .is_dir()
        {
            return Err(AgentError::Failed);
        }
        let mut entries = fs::read_dir(directory).await.or(Err(AgentError::Failed))?;
        let mut attachment = None;
        while let Some(entry) = entries.next_entry().await.or(Err(AgentError::Failed))? {
            if !entry
                .file_type()
                .await
                .or(Err(AgentError::Failed))?
                .is_file()
            {
                continue;
            }
            if attachment.is_some() {
                return Err(AgentError::Failed);
            }
            let path = entry.path();
            let media_type = mime_guess::from_path(&path).first_or_octet_stream();
            let kind = if media_type.type_() == "image" {
                AttachmentKind::CodexImage
            } else {
                AttachmentKind::File
            };
            attachment = Some(Attachment {
                media_type: media_type.to_string(),
                name: entry.file_name().to_string_lossy().into_owned(),
                size_bytes: entry.metadata().await.or(Err(AgentError::Failed))?.len(),
                path,
                kind,
            });
        }
        attachment.ok_or(AgentError::Failed)
    }
}
