//! Output and input receipts collected while the agent closes.

mod restored;

use std::sync::Arc;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId, ToolId};
use runner_core::protocol::tool_details::{AgentTool, ToolKind, ToolState};
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::{
    MessageCommand, Notice, NoticeCommand, TurnCommand, UserMessage,
};
use runner_core::protocol::wire::Count;
use runner_core::{
    AgentError, AgentEvent, ChildEvent, ChildId, Conversation, MemoryDisk, ReplyOutput, Services,
};
use runner_receiver::{MemoryStore, Receiver};
use tokio::sync::mpsc;

use crate::support::{
    AgentPeer, Call, Host, ScriptedDriver, Start, bounded, choice, control, event, ready, send,
    stats, turn,
};

async fn start() -> (
    Host,
    Receiver,
    AgentPeer,
    TurnCommand,
    mpsc::UnboundedReceiver<Start>,
) {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let command = turn("thread", "close");
    send(&backend, BuiltinCommand::Turn(Box::new(command.clone()))).await;
    let agent = bounded(starts.recv()).await.unwrap().connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    (host, backend, agent, command, starts)
}

#[tokio::test]
async fn close_saves_parent_and_child_output_in_driver_order_before_the_turn_ends() {
    let (host, mut backend, mut agent, command, mut starts) = start().await;
    let child = ChildId("child".to_owned());
    agent
        .events_on_close([
            AgentEvent::Child(ChildEvent::Started {
                id: child.clone(),
                parent: None,
                choice: choice(),
                description: Some("Check the result".into()),
            }),
            AgentEvent::Output(ReplyOutput::Tool(AgentTool {
                id: ToolId::new("parent-tool").unwrap(),
                name: "inspect".into(),
                kind: ToolKind::Read,
                target: "result".into(),
                detail: None,
                omitted_detail_bytes: Count::ZERO,
                state: ToolState::Done,
            })),
            AgentEvent::Child(ChildEvent::Output {
                id: child.clone(),
                output: completed("child-reply", "Child answer", Vec::new()),
            }),
            AgentEvent::Child(ChildEvent::Exited {
                id: child,
                error: None,
            }),
            AgentEvent::Conversation(Conversation {
                reference: "saved-at-close".into(),
                login_kind: LoginKind::ApiKey,
            }),
            AgentEvent::Output(completed(
                "parent-reply",
                "Parent answer",
                vec![command.message.id.clone()],
            )),
        ])
        .await;
    send(&backend, BuiltinCommand::Stop(control("stop", &command))).await;
    assert!(matches!(agent.call().await, Call::Close));
    let first = event(&mut backend).await;
    let BuiltinEvent::ThreadStarted(child) = first else {
        panic!("expected child registration before the parent end, got {first:?}");
    };
    assert_eq!(child.parent_turn_id, command.turn_id);
    let BuiltinEvent::TurnStarted(started) = event(&mut backend).await else {
        panic!("expected child turn to start");
    };
    assert_eq!(started.turn.thread_id, child.thread_id);
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::ToolUpdated(update)
        if update.turn.turn_id == command.turn_id && update.tool.id.as_str() == "parent-tool")
    );
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::AssistantCompleted(reply)
        if reply.turn == started.turn && reply.text == "Child answer")
    );
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
        if end.turn == started.turn && end.state == TurnEndState::Finished)
    );
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::AssistantCompleted(reply)
        if reply.turn.turn_id == command.turn_id && reply.text == "Parent answer"
            && reply.user_message_ids == [command.message.id.clone()])
    );
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
        if end.turn.turn_id == command.turn_id && end.state == TurnEndState::Stopped)
    );
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "next"))),
    )
    .await;
    let next = bounded(starts.recv()).await.unwrap();
    assert_eq!(
        next.request
            .conversation
            .as_ref()
            .map(|saved| saved.reference.as_str()),
        Some("saved-at-close")
    );
    let _agent = next.connect();
    host.shutdown().await;
}

#[tokio::test]
async fn a_note_consumed_while_delivery_is_pending_gets_a_receipt_on_stop_or_failure() {
    for stop in [true, false] {
        let (host, mut backend, mut agent, command, _) = start().await;
        let note = NoticeId::new("in-flight-note").unwrap();
        let input = agent.hold_input().await;
        send(
            &backend,
            BuiltinCommand::Notice(NoticeCommand {
                command_id: CommandId::new("offer-note").unwrap(),
                thread_id: command.thread_id.clone(),
                turn_id: command.turn_id.clone(),
                notices: vec![Notice {
                    id: note.clone(),
                    text: "Check this".into(),
                }],
            }),
        )
        .await;
        assert!(matches!(agent.call().await, Call::Input(input, _) if input.notices[0].id == note));
        agent
            .events_on_close([AgentEvent::InputConsumed {
                command_id: Some(CommandId::new("offer-note").unwrap()),
                notices: vec![note.clone()],
            }])
            .await;
        if stop {
            send(
                &backend,
                BuiltinCommand::Stop(control("stop-note", &command)),
            )
            .await;
        } else {
            assert!(input.send(Err(AgentError::Failed)).is_ok());
        }
        assert!(matches!(agent.call().await, Call::Close));
        let receipt = event(&mut backend).await;
        assert!(
            matches!(&receipt, BuiltinEvent::NoticeRead(receipt) if receipt.notice_ids == [note]),
            "expected the offered note receipt before the end with stop={stop}, got {receipt:?}"
        );
        let end = event(&mut backend).await;
        assert!(match end {
            BuiltinEvent::TurnCompleted(end) => stop && end.state == TurnEndState::Stopped,
            BuiltinEvent::TurnFailed(end) => !stop && end.error.code.as_str() == "agent_failed",
            _ => false,
        });
        host.shutdown().await;
    }
}

#[tokio::test]
async fn a_consumed_message_whose_delivery_was_cancelled_by_stop_is_attributed() {
    let (host, mut backend, mut agent, command, _) = start().await;
    let message_id = MessageId::new("in-flight-message").unwrap();
    let _input = agent.hold_input().await;
    send(&backend, message(&command, "offer-message", &message_id)).await;
    assert!(
        matches!(agent.call().await, Call::Input(input, _) if input.message.as_ref().is_some_and(|message| message.id == message_id))
    );
    agent
        .events_on_close([
            AgentEvent::InputConsumed {
                command_id: Some(CommandId::new("offer-message").unwrap()),
                notices: Vec::new(),
            },
            AgentEvent::Output(completed(
                "in-flight-reply",
                "Completed just before Stop",
                vec![message_id.clone()],
            )),
        ])
        .await;
    send(
        &backend,
        BuiltinCommand::Stop(control("stop-message", &command)),
    )
    .await;
    assert!(matches!(agent.call().await, Call::Close));
    let reply = event(&mut backend).await;
    assert!(
        matches!(&reply, BuiltinEvent::AssistantCompleted(reply)
        if reply.user_message_ids == [message_id.clone()]),
        "unexpected output {reply:?}"
    );
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
        if end.state == TurnEndState::Stopped && end.user_message_ids == [command.message.id, message_id])
    );
    send(&backend, stats("after-end")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    host.shutdown().await;
}

fn message(turn: &TurnCommand, command: &str, id: &MessageId) -> BuiltinCommand {
    BuiltinCommand::Message(MessageCommand {
        command_id: CommandId::new(command).unwrap(),
        thread_id: turn.thread_id.clone(),
        turn_id: turn.turn_id.clone(),
        message: UserMessage {
            id: id.clone(),
            text: "Answer this".into(),
        },
        attachments: None,
        notices: None,
    })
}

fn completed(id: &str, text: &str, answers: Vec<MessageId>) -> ReplyOutput {
    ReplyOutput::Completed {
        id: MessageId::new(id).unwrap(),
        text: text.into(),
        answers,
    }
}
