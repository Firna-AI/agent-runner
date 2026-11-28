//! Attachment admission and skill input through the runner connection.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_core::file_service::{
    AttachmentKind, CodexSkillInput, FileOperations, ResolvedAttachment, TurnSkills,
};
use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::files::AttachmentPut;
use runner_core::protocol::files::reports::FilesUnavailable;
use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::ids::{AttachmentId, CommandId, ThreadId};
use runner_core::protocol::optional_reports::{SkillError, SkillRead, SkillReadOutcome};
use runner_core::protocol::replies::Reply;
use runner_core::protocol::turns::Agent;
use runner_core::protocol::wire::{Count, PositiveCount};
use runner_core::{
    FileReport, FileReporter, MemoryDisk, ReportRequest, ServiceError, Services, async_trait,
};

use crate::support::{
    Host, ScriptedDriver, TOKEN, begin_stdio, bounded, builtin, read, send_raw, turn,
};

#[tokio::test]
async fn ordered_attachment_and_skill_data_reach_the_driver_and_reads_are_masked() {
    let (driver, mut starts) = ScriptedDriver::new();
    let files = Arc::new(InputFiles::default());
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            files,
            ..Services::default()
        },
        |settings| {
            settings.files.context_folder = true;
            settings.skills.enabled = true;
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let id = AttachmentId::new("image").unwrap();
    let mut start = turn("thread", "turn");
    start.attachments = Some(vec![id.clone()]);
    start.message.text = "/review".into();
    send_raw(
        &mut writer,
        BuiltinCommand::AttachmentPut(AttachmentPut {
            command_id: CommandId::new("put").unwrap(),
            thread_id: start.thread_id.clone(),
            attachment_id: id,
            name: "image.png".into(),
            media_type: "image/png".into(),
            size_bytes: Count::new(3).unwrap(),
            part_number: PositiveCount::ONE,
            part_count: PositiveCount::ONE,
            data: "YWJj".into(),
        }),
    )
    .await;
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(start))).await;
    send_raw(
        &mut writer,
        BuiltinCommand::SkillRead(SkillRead {
            command_id: CommandId::new("skill").unwrap(),
            agent: Agent::Codex,
            name: "review".into(),
            max_bytes: Count::new(128).unwrap(),
        }),
    )
    .await;
    let start = bounded(starts.recv())
        .await
        .expect("the ordered attachment should allow the turn to start");
    let context = &start.request.initial;
    let attachments = context
        .resolved_attachments
        .as_ref()
        .expect("resolved attachment data");
    assert_eq!(
        attachments[0].path,
        Path::new("/attachments/image/image.png")
    );
    assert_eq!(attachments[0].kind, AttachmentKind::CodexImage);
    let skills = context.codex_skills.as_ref().expect("resolved skill input");
    assert_eq!(skills[0].path, Path::new("/project/skills/review/SKILL.md"));
    let reply = read(&*reader).await;
    assert!(
        matches!(reply, Some(Message::Reply(Reply::SkillRead(ref reply)))
        if matches!(&reply.outcome, SkillReadOutcome::Success { text, .. } if text == "Review [redacted]")),
        "{reply:?}"
    );
    let _agent = start.connect();
    assert!(matches!(
        builtin(&*reader).await,
        runner_core::protocol::events::BuiltinEvent::TurnStarted(_)
    ));
    host.shutdown().await;
}

#[derive(Default)]
struct InputFiles(AtomicBool);

#[async_trait]
impl FileReporter for InputFiles {
    fn operations(&self) -> &dyn FileOperations {
        self
    }

    fn capabilities(&self) -> Vec<KnownCapability> {
        vec![KnownCapability::Attachments, KnownCapability::Skills]
    }

    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        Ok(vec![FileReport::Unavailable(FilesUnavailable {
            root_id: request.roots[0].id.clone(),
        })])
    }
}

#[async_trait]
impl FileOperations for InputFiles {
    async fn attachment_put(&self, _: AttachmentPut) -> Result<(), ServiceError> {
        self.0.store(true, Ordering::Release);
        Ok(())
    }

    async fn attachments(
        &self,
        _: &ThreadId,
        _: &[AttachmentId],
    ) -> Result<Vec<ResolvedAttachment>, ServiceError> {
        if !self.0.load(Ordering::Acquire) {
            return Err(ServiceError);
        }
        Ok(vec![ResolvedAttachment {
            path: PathBuf::from("/attachments/image/image.png"),
            name: "image.png".into(),
            media_type: "image/png".into(),
            size_bytes: Count::new(3).unwrap(),
            kind: AttachmentKind::CodexImage,
        }])
    }

    async fn skill_read(&self, _: &SkillRead) -> Result<String, SkillError> {
        Ok(format!("Review {TOKEN}"))
    }

    async fn turn_skills(&self, _: Agent) -> Option<Box<dyn TurnSkills>> {
        Some(Box::new(Skills))
    }
}

struct Skills;

impl TurnSkills for Skills {
    fn codex_inputs(&self, message: &str) -> Vec<CodexSkillInput> {
        assert_eq!(message, "/review");
        vec![CodexSkillInput {
            name: "review".into(),
            path: PathBuf::from("/project/skills/review/SKILL.md"),
        }]
    }
}
