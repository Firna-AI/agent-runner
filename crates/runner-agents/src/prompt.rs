//! Prompt order, attachment lines, and note associations.

use std::path::PathBuf;

use runner_core::protocol::ids::{AttachmentId, MessageId, NoticeId};
use runner_core::{AgentError, AgentInput};
use serde::Serialize;
use tokio::fs;

const ATTACHMENT_INSTRUCTION: &str = "The sender attached these files. Read each file, or the parts of a large file that you need, before you answer.";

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
}

impl Prompt {
    pub(crate) fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(text.as_str()),
                Part::Image(_) => None,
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
}

impl Prompts {
    pub(crate) async fn build(&self, input: AgentInput) -> Result<Prompt, AgentError> {
        let mut parts = input
            .message
            .as_ref()
            .map(|message| vec![Part::Text(message.text.clone())])
            .unwrap_or_default();
        if !input.attachments.is_empty() {
            parts.push(Part::Text(ATTACHMENT_INSTRUCTION.to_owned()));
            for id in &input.attachments {
                let file = self.attachment(id).await?;
                let description = serde_json::to_string(&file).or(Err(AgentError::Failed))?;
                parts.push(Part::Text(format!("Attached file: {description}")));
                if file.media_type.starts_with("image/") && file.size_bytes <= 25_000_000 {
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
            attachment = Some(Attachment {
                media_type: mime_guess::from_path(&path)
                    .first_or_octet_stream()
                    .to_string(),
                name: entry.file_name().to_string_lossy().into_owned(),
                size_bytes: entry.metadata().await.or(Err(AgentError::Failed))?.len(),
                path,
            });
        }
        attachment.ok_or(AgentError::Failed)
    }
}
