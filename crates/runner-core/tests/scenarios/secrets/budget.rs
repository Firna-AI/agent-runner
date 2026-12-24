//! An agent can receive a backend tool result while its queued input fills the budget.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, MessageId};
use runner_core::protocol::turns::{MessageCommand, UserMessage};
use runner_core::{InputDisposition, MemoryDisk, Services};
use runner_receiver::{MemoryStore, Receiver};
use serde_json::json;

use crate::support::{Call, Host, ScriptedDriver, bounded, event, ready, send, stats, turn};

use super::client::Mcp;
use super::relay::Offer;

#[tokio::test]
async fn a_tool_result_reaches_the_agent_at_zero_command_budget() {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::spawn(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
    );
    let mut backend = bounded(Receiver::accept(
        host.pipe(),
        None,
        Arc::new(MemoryStore::default()),
        &Offer("lookup"),
    ))
    .await
    .unwrap();
    ready(&mut backend).await;
    let turn = turn("thread", "tool-at-zero-budget");
    send(&backend, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    let mut mcp = Mcp::start(&start.request.runner_mcp);
    let mut agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    mcp.initialize().await;
    mcp.call(2, "lookup", json!({})).await;
    let BuiltinEvent::ToolCall(call) = event(&mut backend).await else {
        panic!("expected a backend tool call");
    };

    agent.defer(true);
    for index in 0..backend.welcome().command_budget.unwrap().get() {
        let id = format!("queued-{index}");
        send(
            &backend,
            BuiltinCommand::Message(MessageCommand {
                command_id: CommandId::new(&id).unwrap(),
                thread_id: turn.thread_id.clone(),
                turn_id: turn.turn_id.clone(),
                message: UserMessage {
                    id: MessageId::new(id).unwrap(),
                    text: "Deferred input".to_owned(),
                },
                attachments: None,
                notices: None,
            }),
        )
        .await;
        assert!(matches!(
            agent.call().await,
            Call::Input(_, InputDisposition::Deferred)
        ));
    }

    let sender = backend.commands();
    let mut context = Context::from_waker(Waker::noop());
    let mut ordinary = pin!(sender.send(Command::Builtin(stats("still-full"))));
    assert_eq!(ordinary.as_mut().poll(&mut context), Poll::Pending);
    let mut result = pin!(sender.reply_to_tool(
        CommandId::new("answer-tool").unwrap(),
        &call,
        "record found".to_owned(),
        false,
    ));
    assert_eq!(result.as_mut().poll(&mut context), Poll::Ready(Ok(())));
    let reply = mcp.reply().await;
    assert_eq!(reply["id"], 2);
    assert_eq!(
        reply["result"],
        json!({"isError":false,"content":[{"type":"text","text":"record found"}]})
    );
    assert_eq!(ordinary.as_mut().poll(&mut context), Poll::Pending);
    mcp.close().await;
    drop(backend);
    host.shutdown().await;
}
