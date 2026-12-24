//! Turn-closing races synchronized with a blocked file checkpoint.

use std::sync::Arc;

use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::ids::{CommandId, MessageId};
use runner_core::protocol::turn_events::{TurnContext, TurnEndReason, TurnEndState};
use runner_core::protocol::turns::{MessageCommand, TurnCommand, UserMessage};
use runner_core::protocol::wire::Count;
use runner_core::{
    AgentEvent, FileCheckpoint, FileReport, FileReporter, InputDisposition, MemoryDisk,
    ReportRequest, RootSettings, ServiceError, Services, TurnFiles, async_trait,
};
use runner_receiver::MemoryStore;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

use crate::support::{
    Call, Host, ScriptedDriver, begin_stdio, bounded, builtin, control, event, read, ready, send,
    send_raw, stats, turn,
};

#[derive(Clone)]
struct HeldScan {
    entered: Arc<Semaphore>,
    release: Arc<Semaphore>,
}

impl Default for HeldScan {
    fn default() -> Self {
        Self {
            entered: Arc::new(Semaphore::new(0)),
            release: Arc::new(Semaphore::new(0)),
        }
    }
}

#[async_trait]
impl FileReporter for HeldScan {
    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        Services::default().files.report(request).await
    }

    async fn checkpoint(
        &self,
        _: &[RootSettings],
        _: &TurnContext,
    ) -> Result<Option<Box<dyn FileCheckpoint>>, ServiceError> {
        Ok(Some(Box::new(self.clone())))
    }
}

#[async_trait]
impl FileCheckpoint for HeldScan {
    async fn changes(self: Box<Self>) -> Result<TurnFiles, ServiceError> {
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        Ok(TurnFiles {
            files: Vec::new(),
            omitted_file_count: Count::ZERO,
        })
    }
}

fn message(turn: &TurnCommand, id: &str) -> BuiltinCommand {
    BuiltinCommand::Message(MessageCommand {
        command_id: CommandId::new(id).unwrap(),
        thread_id: turn.thread_id.clone(),
        turn_id: turn.turn_id.clone(),
        message: UserMessage {
            id: MessageId::new(id).unwrap(),
            text: "one more message".into(),
        },
        attachments: None,
        notices: None,
    })
}

#[derive(Debug, Clone, Copy)]
enum EndBy {
    Idle,
    Interrupt,
    FinishedWithDeferredInput,
}

#[tokio::test]
async fn an_idle_turn_warns_about_late_messages_after_its_end() {
    assert_late_warnings(EndBy::Idle).await;
}

#[tokio::test]
async fn an_interrupted_turn_warns_about_late_messages_after_its_end() {
    assert_late_warnings(EndBy::Interrupt).await;
}

#[tokio::test]
async fn an_agent_end_warns_about_deferred_and_late_messages_after_its_end() {
    assert_late_warnings(EndBy::FinishedWithDeferredInput).await;
}

async fn assert_late_warnings(end_by: EndBy) {
    let scan = HeldScan::default();
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            files: Arc::new(scan.clone()),
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let turn = turn("thread", "closing");
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    let mut agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));
    let mut expected = Vec::new();

    match end_by {
        EndBy::Idle => agent.event(AgentEvent::Idle),
        EndBy::Interrupt => {
            send_raw(
                &mut writer,
                BuiltinCommand::Interrupt(control("interrupt", &turn)),
            )
            .await;
            assert!(matches!(agent.call().await, Call::Interrupt));
        }
        EndBy::FinishedWithDeferredInput => {
            agent.defer(true);
            send_raw(&mut writer, message(&turn, "deferred")).await;
            assert!(matches!(
                agent.call().await,
                Call::Input(_, InputDisposition::Deferred)
            ));
            expected.push("deferred");
            agent.event(AgentEvent::Finished(TurnEndReason::BackgroundWorkLimit));
        }
    }
    assert!(matches!(agent.call().await, Call::Close));
    bounded(scan.entered.acquire()).await.unwrap().forget();
    send_raw(&mut writer, message(&turn, "late")).await;
    expected.push("late");
    send_raw(&mut writer, stats("before-end")).await;
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    scan.release.add_permits(1);
    let end = builtin(&*reader).await;
    assert!(
        matches!(&end, BuiltinEvent::TurnCompleted(end)
            if end.user_message_ids == [turn.message.id.clone()]),
        "{end:?}"
    );
    writer.shutdown().await.unwrap();

    let mut warnings = Vec::new();
    while let Some(Message::Event(event)) = read(&*reader).await {
        let Event::Builtin(BuiltinEvent::RunnerWarning(warning)) = event.event else {
            panic!("expected warnings after {end:?}");
        };
        assert_eq!(warning.diagnostic.code.as_str(), "turn_not_running");
        assert_eq!(warning.turn_id, None);
        warnings.push(warning.command_id);
    }
    let expected: Vec<_> = expected
        .into_iter()
        .map(|id| Some(CommandId::new(id).unwrap()))
        .collect();
    assert_eq!(warnings, expected, "{end_by:?}");
    host.wait().await;
}

#[tokio::test]
async fn stop_received_during_the_file_scan_selects_stopped_in_the_end_save() {
    let scan = HeldScan::default();
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            files: Arc::new(scan.clone()),
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let turn = turn("thread", "scan-stop");
    send(&backend, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    agent.event(AgentEvent::Idle);
    bounded(scan.entered.acquire()).await.unwrap().forget();
    send(&backend, BuiltinCommand::Stop(control("stop-scan", &turn))).await;
    send(&backend, stats("after-stop")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    scan.release.add_permits(1);
    let end = event(&mut backend).await;
    assert!(
        matches!(&end, BuiltinEvent::TurnCompleted(end)
        if end.state == TurnEndState::Stopped && end.files_unavailable.is_none()),
        "{end:?}"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn a_failed_turn_ends_without_asking_for_a_file_scan() {
    let scan = HeldScan::default();
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            files: Arc::new(scan.clone()),
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let turn = turn("thread", "failed-scan");
    send(&backend, BuiltinCommand::Turn(Box::new(turn))).await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    drop(agent);
    let end = tokio::select! {
        _ = scan.entered.acquire() => None,
        end = event(&mut backend) => Some(end),
    };
    assert!(
        matches!(&end, Some(BuiltinEvent::TurnFailed(end)) if end.error.code.as_str() == "agent_failed"),
        "{end:?}"
    );
    host.shutdown().await;
}
