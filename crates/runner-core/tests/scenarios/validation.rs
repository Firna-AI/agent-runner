//! Malformed input and failed acceptance cannot launch an agent.

mod admission;

use std::sync::Arc;

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::ids::{CommandId, MessageId, TurnId};
use runner_core::protocol::turns::SettingsCommand;
use runner_core::{
    AgentDriver, AgentError, AgentEvent, AgentSession, AgentStart, ChildEvent, ChildId, MemoryDisk,
    Services, async_trait,
};
use tokio::io::AsyncWriteExt;

use crate::support::{
    Host, ScriptedDriver, TOKEN, begin_stdio, bounded, builtin, choice, send_line, send_raw, turn,
};

struct Unavailable;

#[async_trait]
impl AgentDriver for Unavailable {
    fn offers(&self) -> Vec<AgentOffer> {
        Vec::new()
    }

    async fn start(&self, _: AgentStart) -> Result<Box<dyn AgentSession>, AgentError> {
        panic!("an unavailable agent must never start");
    }
}

#[tokio::test]
async fn invalid_commands_are_reported_and_a_missing_agent_fails_without_starting() {
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver: Arc::new(Unavailable),
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;

    send_line(
        &mut writer,
        br#"{"type":"unsupported.operation","commandId":"other"}"#,
    )
    .await;
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::RunnerWarning(event) if event.diagnostic.code.as_str() == "invalid_command")
    );
    send_line(
        &mut writer,
        br#"{"type":"ext.sample.operation","commandId":"extension-disabled"}"#,
    )
    .await;
    let warning = builtin(&*reader).await;
    assert!(
        matches!(&warning, BuiltinEvent::RunnerWarning(event)
        if event.diagnostic.code.as_str() == "invalid_command"
            && event.command_id.as_ref().map(|id| id.as_str()) == Some("extension-disabled")),
        "{warning:?}"
    );
    send_line(
        &mut writer,
        br#"{"type":"turn","commandId":"malformed","threadId":"thread","turnId":"malformed"}"#,
    )
    .await;
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::TurnFailed(event) if event.turn.turn_id.as_str() == "malformed" && event.error.code.as_str() == "invalid_command")
    );
    let unavailable = Message::Command(Command::Builtin(BuiltinCommand::Turn(Box::new(turn(
        "thread",
        "unavailable",
    )))));
    send_line(&mut writer, &codec::encode(&unavailable).unwrap()).await;
    assert!(
        matches!(builtin(&*reader).await, BuiltinEvent::TurnFailed(event) if event.turn.turn_id.as_str() == "unavailable" && event.error.code.as_str() == "agent_unavailable")
    );
    writer.shutdown().await.unwrap();
    host.wait().await;
}

#[tokio::test]
async fn a_malformed_author_warns_once_and_the_turn_runs_without_it() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    for (key, author) in [
        ("author-shape", serde_json::json!({"email": 42})),
        (
            "author-identity",
            serde_json::json!({"name":"<<<>>>","email":"valid@example.test"}),
        ),
    ] {
        let command = turn("thread", key);
        let wire = Message::Command(Command::Builtin(BuiltinCommand::Turn(Box::new(
            command.clone(),
        ))));
        let mut value: serde_json::Value =
            serde_json::from_slice(&codec::encode(&wire).unwrap()).unwrap();
        value["commitAuthor"] = author;
        let line = serde_json::to_vec(&value).unwrap();
        send_line(&mut writer, &line).await;
        send_line(&mut writer, &line).await;
        let warning = builtin(&*reader).await;
        assert!(
            matches!(&warning, BuiltinEvent::RunnerWarning(warning)
            if warning.diagnostic.code.as_str() == "invalid_commit_author"
            && warning.command_id.as_ref() == Some(&command.command_id)),
            "{warning:?}"
        );
        let start = bounded(starts.recv()).await.unwrap();
        assert_eq!(start.request.commit_author, None);
        let agent = start.connect();
        assert!(matches!(
            builtin(&*reader).await,
            BuiltinEvent::TurnStarted(_)
        ));
        agent.event(AgentEvent::Idle);
        assert!(matches!(
            builtin(&*reader).await,
            BuiltinEvent::TurnCompleted(_)
        ));
    }
    writer.shutdown().await.unwrap();
    host.wait().await;
}

#[tokio::test]
async fn a_dropped_answer_failure_uses_its_own_terminal_code() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    send_raw(
        &mut writer,
        BuiltinCommand::Turn(Box::new(turn("thread", "dropped"))),
    )
    .await;
    bounded(starts.recv())
        .await
        .unwrap()
        .fail(AgentError::AnswerDropped);
    let failed = builtin(&*reader).await;
    assert!(
        matches!(&failed, BuiltinEvent::TurnFailed(end)
        if end.error.code.as_str() == "answer_dropped"),
        "{failed:?}"
    );
    writer.shutdown().await.unwrap();
    host.wait().await;
}

#[tokio::test]
async fn unsafe_message_identity_rejects_the_turn_but_unsafe_turn_identity_only_warns() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let mut command = turn("thread", "unsafe-message");
    command.message.id = MessageId::new(TOKEN).unwrap();
    let mut unsafe_turn = turn("thread", "unsafe-turn");
    unsafe_turn.turn_id = TurnId::new(TOKEN).unwrap();
    for command in [command, unsafe_turn] {
        let wire = Message::Command(Command::Builtin(BuiltinCommand::Turn(Box::new(command))));
        send_line(&mut writer, &codec::encode(&wire).unwrap()).await;
    }
    send_line(
        &mut writer,
        format!(r#"{{"type":"turn","commandId":"bad","threadId":"{TOKEN}","turnId":"turn"}}"#)
            .as_bytes(),
    )
    .await;
    let failure = builtin(&*reader).await;
    assert!(
        matches!(&failure, BuiltinEvent::TurnFailed(end) if end.turn.turn_id.as_str() == "unsafe-message" &&
        end.error.code.as_str() == "invalid_command" && end.user_message_ids.is_empty()),
        "{failure:?}"
    );
    for _ in 0..2 {
        assert!(
            matches!(builtin(&*reader).await, BuiltinEvent::RunnerWarning(warning)
            if warning.diagnostic.code.as_str() == "invalid_command" && warning.turn_id.is_none() && warning.thread_id.is_none())
        );
    }
    assert!(starts.try_recv().is_err());
    writer.shutdown().await.unwrap();
    host.wait().await;
}

#[tokio::test]
async fn a_command_for_a_read_only_thread_warns_with_the_command_id() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let (reader, mut writer) = begin_stdio(&host).await;
    let turn = turn("thread", "parent");
    send_raw(&mut writer, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));
    agent.event(AgentEvent::Child(ChildEvent::Started {
        id: ChildId("child".into()),
        parent: None,
        choice: choice(),
        description: None,
    }));
    let BuiltinEvent::ThreadStarted(child) = builtin(&*reader).await else {
        panic!("expected thread.started");
    };
    assert!(matches!(
        builtin(&*reader).await,
        BuiltinEvent::TurnStarted(_)
    ));
    let command_id = CommandId::new("change-child-settings").unwrap();
    send_raw(
        &mut writer,
        BuiltinCommand::Settings(SettingsCommand {
            command_id: command_id.clone(),
            thread_id: child.thread_id,
            choice: choice(),
        }),
    )
    .await;
    let warning = builtin(&*reader).await;
    assert!(
        matches!(&warning, BuiltinEvent::RunnerWarning(warning)
        if warning.diagnostic.code.as_str() == "read_only_thread" && warning.command_id.as_ref() == Some(&command_id)),
        "{warning:?}"
    );
    writer.shutdown().await.unwrap();
    host.wait().await;
}
