//! Secret approval expiry and turn cancellation.

use std::collections::BTreeMap;
use std::sync::Arc;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, SecretName};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::{AgentEvent, MemoryDisk, Services};
use runner_receiver::{MemoryStore, Receiver};
use serde_json::{Value, json};

use crate::support::{Host, ScriptedDriver, bounded, event, ready, send, stats, turn};

use super::client::Mcp;
use super::relay::Offer;

#[tokio::test]
async fn the_approval_deadline_expires_the_call_and_a_late_grant_is_ignored() {
    let (driver, mut starts) = ScriptedDriver::new();
    let services = Services {
        driver,
        ..Services::default()
    };
    let filter = services.filter.clone();
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "expires"))),
    )
    .await;
    let start = bounded(starts.recv()).await.unwrap();
    let mut mcp = Mcp::start(&start.request.runner_mcp);
    let _agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    mcp.initialize().await;
    mcp.call(
        2,
        "run_with_secrets",
        json!({"secrets":["PREVIEW_TOKEN"], "command":"true"}),
    )
    .await;
    let BuiltinEvent::SecretRequest(request) = event(&mut backend).await else {
        panic!("expected an approval request");
    };
    host.advance_clock_to(request.expires_at);
    assert_eq!(mcp.secret_reply(2).await, json!({"status":"expired"}));
    let value = "separate-late-value";
    bounded(backend.commands().grant_secrets(
        CommandId::new("late").unwrap(),
        &request,
        grant(value),
    ))
    .await
    .unwrap();
    send(&backend, stats("after-expiry")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    assert_eq!(filter.text(value).unwrap(), value);
    mcp.close().await;
    host.shutdown().await;
}

#[tokio::test]
async fn natural_turn_end_releases_pending_secret_and_backend_calls() {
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
    let turn = turn("thread", "ends");
    send(&backend, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    let mut mcp = Mcp::start(&start.request.runner_mcp);
    let agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    mcp.initialize().await;
    mcp.call(
        2,
        "run_with_secrets",
        json!({"secrets":["PREVIEW_TOKEN"], "command":"true"}),
    )
    .await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::SecretRequest(_)
    ));
    mcp.call(3, "lookup", json!({})).await;
    let BuiltinEvent::ToolCall(call) = event(&mut backend).await else {
        panic!("expected a backend tool call");
    };
    agent.event(AgentEvent::Idle);
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.turn.turn_id == turn.turn_id)
    );
    let mut replies = [mcp.reply().await, mcp.reply().await];
    replies.sort_by_key(|reply| reply["id"].as_u64().unwrap());
    assert_eq!(replies[0]["id"], 2);
    let reply: Value =
        serde_json::from_str(replies[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply, json!({"status":"expired"}));
    assert_eq!(replies[1]["id"], 3);
    assert_eq!(replies[1]["result"]["isError"], true);
    bounded(backend.commands().reply_to_tool(
        CommandId::new("late-result").unwrap(),
        &call,
        "Late".to_owned(),
        false,
    ))
    .await
    .unwrap();
    send(&backend, stats("after-turn-end")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    mcp.close().await;
    host.shutdown().await;
}

fn grant(value: &str) -> BTreeMap<SecretName, SensitiveString> {
    BTreeMap::from([(
        SecretName::new("PREVIEW_TOKEN").unwrap(),
        SensitiveString::new(value),
    )])
}

#[tokio::test]
async fn an_oversized_approval_emits_a_warning_and_returns_a_tool_error() {
    let (driver, mut starts) = ScriptedDriver::new();
    let services = Services {
        driver,
        ..Services::default()
    };
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "oversized"))),
    )
    .await;
    let start = bounded(starts.recv()).await.unwrap();
    let mut mcp = Mcp::start(&start.request.runner_mcp);
    let _agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    mcp.initialize().await;
    let reason = "\u{0000}".repeat(175_000);
    mcp.call(
        2,
        "run_with_secrets",
        json!({"secrets":["PREVIEW_TOKEN"], "command":"true", "reason":reason}),
    )
    .await;
    assert_eq!(mcp.reply().await["result"]["isError"], true);
    send(&backend, stats("after-oversized-request")).await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::RunnerWarning(warning)
        if warning.diagnostic.code.as_str() == "event_too_large")
    );
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    mcp.close().await;
    host.shutdown().await;
}
