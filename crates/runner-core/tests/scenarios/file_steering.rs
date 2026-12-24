//! Attachment lookup keeps a running turn's steering visible.

use std::path::PathBuf;
use std::sync::Arc;

use runner_core::file_service::{AttachmentKind, FileOperations, ResolvedAttachment};
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::files::reports::FilesUnavailable;
use runner_core::protocol::handshake::KnownCapability;
use runner_core::protocol::ids::{AttachmentId, CommandId, MessageId, ThreadId};
use runner_core::protocol::turn_events::TurnEndReason;
use runner_core::protocol::turns::{MessageCommand, TurnCommand, UserMessage};
use runner_core::protocol::wire::Count;
use runner_core::{
    AgentEvent, FileReport, FileReporter, MemoryDisk, ReplyOutput, ReportRequest, ServiceError,
    Services, async_trait,
};
use runner_receiver::{MemoryStore, Receiver};
use tokio::sync::Notify;

use crate::support::{
    AgentPeer, Call, Host, ScriptedDriver, bounded, control, event, ready, send, turn,
};

#[tokio::test]
async fn a_waiting_attachment_message_keeps_the_turn_open_when_the_agent_is_idle() {
    let (host, mut backend, mut agent, files, _) = begin().await;
    agent.event(AgentEvent::Idle);
    agent.event(AgentEvent::Output(ReplyOutput::Thinking));
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnThinking(_)
    ));

    files.release.notify_one();
    assert_message(agent.call().await);
    agent.event(AgentEvent::Idle);
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnCompleted(end)
            if end.user_message_ids.iter().any(|id| id.as_str() == "second")
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn interrupt_reaches_the_agent_during_an_attachment_lookup() {
    let (host, backend, mut agent, files, start) = begin().await;
    send(&backend, BuiltinCommand::Interrupt(control("cut", &start))).await;
    assert!(matches!(agent.call().await, Call::Interrupt));

    files.release.notify_one();
    assert_message(agent.call().await);
    host.shutdown().await;
}

#[tokio::test]
async fn an_ended_turn_releases_an_attachment_lookup_for_its_message() {
    let (host, mut backend, agent, files, start) = begin().await;
    agent.event(AgentEvent::Finished(TurnEndReason::BackgroundWorkLimit));
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
        if end.turn.turn_id == start.turn_id && end.end_reason == Some(TurnEndReason::BackgroundWorkLimit))
    );
    bounded(files.finished.notified()).await;
    host.shutdown().await;
}

async fn begin() -> (Host, Receiver, AgentPeer, Arc<HeldAttachment>, TurnCommand) {
    let (driver, mut starts) = ScriptedDriver::new();
    let files = Arc::new(HeldAttachment::default());
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            files: files.clone(),
            ..Services::default()
        },
        |settings| settings.files.context_folder = true,
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let start = turn("thread", "turn");
    send(&backend, BuiltinCommand::Turn(Box::new(start.clone()))).await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));

    send(
        &backend,
        BuiltinCommand::Message(MessageCommand {
            command_id: CommandId::new("follow-up").unwrap(),
            thread_id: start.thread_id.clone(),
            turn_id: start.turn_id.clone(),
            message: UserMessage {
                id: MessageId::new("second").unwrap(),
                text: "Read the attached file.".into(),
            },
            attachments: Some(vec![AttachmentId::new("notes").unwrap()]),
            notices: None,
        }),
    )
    .await;
    bounded(files.entered.notified()).await;
    (host, backend, agent, files, start)
}

fn assert_message(call: Call) {
    assert!(
        matches!(call, Call::Input(input, _)
            if input.message.as_ref().is_some_and(|message| message.id.as_str() == "second")
            && input.attachments.len() == 1),
        "the waiting message must reach the driver with its resolved attachment"
    );
}

#[derive(Default)]
struct HeldAttachment {
    entered: Notify,
    release: Notify,
    finished: Notify,
}

struct NotifyWhenDone<'a>(&'a Notify);

impl Drop for NotifyWhenDone<'_> {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[async_trait]
impl FileReporter for HeldAttachment {
    fn operations(&self) -> &dyn FileOperations {
        self
    }

    fn capabilities(&self) -> Vec<KnownCapability> {
        vec![KnownCapability::Attachments]
    }

    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        Ok(vec![FileReport::Unavailable(FilesUnavailable {
            root_id: request.roots[0].id.clone(),
        })])
    }
}

#[async_trait]
impl FileOperations for HeldAttachment {
    async fn attachments(
        &self,
        _: &ThreadId,
        _: &[AttachmentId],
    ) -> Result<Vec<ResolvedAttachment>, ServiceError> {
        let _done = NotifyWhenDone(&self.finished);
        self.entered.notify_one();
        self.release.notified().await;
        Ok(vec![ResolvedAttachment {
            path: PathBuf::from("/project/notes.txt"),
            name: "notes.txt".into(),
            media_type: "text/plain".into(),
            size_bytes: Count::ZERO,
            kind: AttachmentKind::File,
        }])
    }
}
