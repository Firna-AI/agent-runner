//! Turn registration, refusal ends, child threads, and tool detail assembly.

use std::sync::Arc;

use runner_receiver::protocol::codec::Message;
use runner_receiver::protocol::commands::{BuiltinCommand, Command};
use runner_receiver::protocol::credentials::{GatewayCredential, LoginKind, TurnCredential};
use runner_receiver::protocol::events::BuiltinEvent;
use runner_receiver::protocol::handshake::Hello;
use runner_receiver::protocol::ids::{CommandId, MessageId, ThreadId, ToolId, TurnId};
use runner_receiver::protocol::refusals::RefusalReason;
use runner_receiver::protocol::sensitive::SensitiveString;
use runner_receiver::protocol::tool_details::{AgentTool, ToolDetailPart, ToolKind, ToolState};
use runner_receiver::protocol::turn_events::{ThreadStarted, TurnContext, TurnStarted};
use runner_receiver::protocol::turns::{
    Agent, AgentChoice, Effort, TurnCommand, TurnControl, UserMessage,
};
use runner_receiver::protocol::wire::{Count, PositiveCount, Timestamp};
use runner_receiver::{Error, MemoryStore, Receiver, StoredEvent, TurnStatus};

use crate::support::{Peer, bounded, connected, delivery, envelope, hello, refused};

pub(super) fn turn(thread_id: &str, turn_id: &str) -> TurnContext {
    TurnContext {
        thread_id: ThreadId::new(thread_id).unwrap(),
        turn_id: TurnId::new(turn_id).unwrap(),
    }
}

fn choice() -> AgentChoice {
    AgentChoice {
        agent: Agent::Codex,
        model: "test-model".to_owned(),
        effort: Effort::Low,
        fast: false,
    }
}

fn started(turn: &TurnContext) -> BuiltinEvent {
    BuiltinEvent::TurnStarted(TurnStarted {
        turn: turn.clone(),
        choice: choice(),
        message_ids: Vec::new(),
        started_at: Timestamp::from_millis(123).unwrap(),
    })
}

pub(super) async fn register(receiver: &Receiver, peer: &Peer, turn: &TurnContext) {
    let command = Command::Builtin(BuiltinCommand::Turn(Box::new(TurnCommand {
        command_id: CommandId::new("start-turn").unwrap(),
        thread_id: turn.thread_id.clone(),
        turn_id: turn.turn_id.clone(),
        choice: choice(),
        message: UserMessage {
            id: MessageId::new("message").unwrap(),
            text: "test input".to_owned(),
        },
        credential: TurnCredential::Gateway(GatewayCredential {
            gateway_url: "https://example.invalid".to_owned(),
            token: SensitiveString::new("fake-turn-token"),
            login_kind: LoginKind::ApiKey,
            account: None,
            prompt_cache_ttl: None,
            git_credential_url: None,
        }),
        attachments: None,
        instructions: None,
        commit_author: None,
        mcp_servers: None,
        notices: None,
    })));
    bounded(receiver.commands().send(command.clone()))
        .await
        .unwrap();
    assert_eq!(peer.read().await, Some(Message::Command(command)));
}

pub(super) async fn send_start(
    receiver: &mut Receiver,
    peer: &mut Peer,
    hello: &Hello,
    number: u64,
    turn: &TurnContext,
) {
    peer.send(&envelope(hello, number, started(turn))).await;
    let StoredEvent::Builtin(event) = delivery(receiver).await.event else {
        panic!("expected a turn start");
    };
    assert!(matches!(event.event, BuiltinEvent::TurnStarted(start) if start.turn == *turn));
    peer.confirm(hello, number).await;
}

#[tokio::test]
async fn refused_end_finishes_the_turn_and_late_events_leave_that_end_intact() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
    let turn = turn("thread", "turn");
    register(&receiver, &peer, &turn).await;
    assert_eq!(
        store
            .turn_status(&hello.runner_id, &hello.stream_id, &turn)
            .unwrap(),
        Some(TurnStatus::Sent)
    );
    send_start(&mut receiver, &mut peer, &hello, 1, &turn).await;

    peer.send_event_json(
        &hello,
        2,
        r#"{"type":"turn.failed","threadId":"thread","turnId":"turn","error":false}"#,
    )
    .await;
    let end = delivery(&mut receiver).await;
    assert_eq!(end.ended_turn.as_ref(), Some(&turn));
    refused(end, "turn.failed", RefusalReason::Invalid);
    peer.confirm(&hello, 2).await;
    assert_eq!(
        store
            .turn_status(&hello.runner_id, &hello.stream_id, &turn)
            .unwrap(),
        Some(TurnStatus::Ended)
    );

    peer.send(&envelope(
        &hello,
        3,
        BuiltinEvent::TurnThinking(turn.clone()),
    ))
    .await;
    let late = delivery(&mut receiver).await;
    assert!(
        matches!(late.event, StoredEvent::Builtin(event) if event.event == BuiltinEvent::TurnThinking(turn.clone()))
    );
    assert!(late.ended_turn.is_none());
    peer.confirm(&hello, 3).await;

    peer.send_event_json(&hello, 4, r#"{"type":"turn.completed","threadId":"thread","turnId":"turn","state":"stopped","durationMs":0,"files":[],"omittedFileCount":0,"userMessageIds":[]}"#).await;
    let late_end = delivery(&mut receiver).await;
    assert!(matches!(late_end.event, StoredEvent::Builtin(_)));
    assert!(late_end.ended_turn.is_none());
    peer.confirm(&hello, 4).await;
    assert_eq!(
        store
            .turn_status(&hello.runner_id, &hello.stream_id, &turn)
            .unwrap(),
        Some(TurnStatus::Ended)
    );
    assert_eq!(
        store
            .receipts(&hello.runner_id, &hello.stream_id)
            .unwrap()
            .len(),
        4
    );
}

#[tokio::test]
async fn subagent_turns_are_known_from_their_start_and_their_thread_is_read_only() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut receiver, mut peer) = connected(store.clone(), &hello).await;
    let parent = turn("parent-thread", "parent-turn");
    let child = turn("child-thread", "child-turn");
    register(&receiver, &peer, &parent).await;
    peer.send(&envelope(
        &hello,
        1,
        BuiltinEvent::ThreadStarted(ThreadStarted {
            thread_id: child.thread_id.clone(),
            parent_thread_id: parent.thread_id,
            parent_turn_id: parent.turn_id,
            agent: Agent::Codex,
            description: None,
        }),
    ))
    .await;
    assert!(matches!(
        delivery(&mut receiver).await.event,
        StoredEvent::Builtin(_)
    ));
    peer.confirm(&hello, 1).await;

    let stop = Command::Builtin(BuiltinCommand::Stop(TurnControl {
        command_id: CommandId::new("stop-child").unwrap(),
        thread_id: child.thread_id.clone(),
        turn_id: child.turn_id.clone(),
    }));
    assert_eq!(
        receiver.commands().send(stop).await,
        Err(Error::ReadOnlyThread)
    );
    peer.send(&envelope(
        &hello,
        2,
        BuiltinEvent::TurnThinking(child.clone()),
    ))
    .await;
    refused(
        delivery(&mut receiver).await,
        "turn.thinking",
        RefusalReason::TurnNotActive,
    );
    peer.confirm(&hello, 2).await;

    send_start(&mut receiver, &mut peer, &hello, 3, &child).await;
    assert_eq!(
        store
            .turn_status(&hello.runner_id, &hello.stream_id, &child)
            .unwrap(),
        Some(TurnStatus::Started)
    );
}

#[tokio::test]
async fn joins_hidden_tool_parts_across_reconnects_and_refuses_a_stray_part() {
    let store = Arc::new(MemoryStore::default());
    let hello = hello();
    let (mut first, mut peer) = connected(store.clone(), &hello).await;
    let turn = turn("thread", "turn");
    register(&first, &peer, &turn).await;

    let tool_id = ToolId::new("tool").unwrap();
    let part = ToolDetailPart {
        turn: turn.clone(),
        tool_id: tool_id.clone(),
        part_number: PositiveCount::ONE,
        final_part: false,
        detail: "look ".to_owned(),
        tool: Some(AgentTool {
            id: tool_id,
            name: "read".to_owned(),
            kind: ToolKind::Read,
            target: "file".to_owned(),
            detail: None,
            omitted_detail_bytes: Count::new(9).unwrap(),
            state: ToolState::Done,
        }),
    };
    peer.send(&envelope(
        &hello,
        1,
        BuiltinEvent::ToolDetailPart(part.clone()),
    ))
    .await;
    peer.confirm(&hello, 1).await;
    drop(peer);
    assert!(bounded(first.next()).await.is_none());

    let (mut second, mut peer) = connected(store, &hello).await;
    assert_eq!(second.welcome().confirmed_through.get(), 1);
    let part = ToolDetailPart {
        part_number: PositiveCount::new(2).unwrap(),
        final_part: true,
        detail: "👋".to_owned(),
        tool: None,
        ..part
    };
    peer.send(&envelope(
        &hello,
        2,
        BuiltinEvent::ToolDetailPart(part.clone()),
    ))
    .await;
    let StoredEvent::Builtin(event) = delivery(&mut second).await.event else {
        panic!("expected one assembled tool update");
    };
    let BuiltinEvent::ToolUpdated(update) = event.event else {
        panic!("expected tool.updated");
    };
    assert_eq!(event.header.event_number.get(), 2);
    assert_eq!(update.turn, turn);
    assert_eq!(update.tool.detail.as_deref(), Some("look 👋"));
    assert_eq!(update.tool.omitted_detail_bytes.get(), 9);
    peer.confirm(&hello, 2).await;

    peer.send(&envelope(&hello, 3, BuiltinEvent::ToolDetailPart(part)))
        .await;
    refused(
        delivery(&mut second).await,
        "tool.updated",
        RefusalReason::Invalid,
    );
    peer.confirm(&hello, 3).await;
}
