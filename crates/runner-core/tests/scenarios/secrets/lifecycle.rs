//! Secret approval expiry, turn cancellation, and process group cleanup.

use std::collections::BTreeMap;
use std::sync::Arc;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, SecretName};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::{AgentEvent, MemoryDisk, Services};
use runner_receiver::{MemoryStore, Receiver};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe::OpenOptions;
use tokio::process::Command;

use crate::support::{Host, ScriptedDriver, bounded, control, event, ready, send, stats, turn};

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

#[tokio::test]
async fn stop_terminates_the_shell_and_its_background_child() {
    let root = tempfile::tempdir().unwrap();
    let ready_path = root.path().join("ready.fifo");
    let hold_path = root.path().join("hold.fifo");
    let status = bounded(
        Command::new("mkfifo")
            .args([&ready_path, &hold_path])
            .status(),
    )
    .await
    .unwrap();
    assert!(status.success());
    let pipes = OpenOptions::new();
    let mut ready_child = pipes.open_receiver(&ready_path).unwrap();
    let ready_guard = pipes.open_sender(&ready_path).unwrap();
    let hold_guard = pipes.open_receiver(&hold_path).unwrap();
    let _hold_child = pipes.open_sender(&hold_path).unwrap();

    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
        |settings| settings.roots[0].path = root.path().to_owned(),
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    let turn = turn("thread", "stop");
    send(&backend, BuiltinCommand::Turn(Box::new(turn.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    let mut mcp = Mcp::start(&start.request.runner_mcp);
    let _agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    mcp.initialize().await;
    let command = "(printf r >&3; read line < hold.fifo) 3>ready.fifo & wait";
    mcp.call(
        2,
        "run_with_secrets",
        json!({"secrets":["PREVIEW_TOKEN"], "command":command}),
    )
    .await;
    let BuiltinEvent::SecretRequest(request) = event(&mut backend).await else {
        panic!("expected an approval request");
    };
    bounded(backend.commands().grant_secrets(
        CommandId::new("allow-background").unwrap(),
        &request,
        grant("t"),
    ))
    .await
    .unwrap();
    let mut marker = [0];
    assert_eq!(bounded(ready_child.read(&mut marker)).await.unwrap(), 1);
    assert_eq!(&marker, b"r");
    drop(ready_guard);
    drop(hold_guard);
    send(&backend, BuiltinCommand::Stop(control("stop-now", &turn))).await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.state == TurnEndState::Stopped)
    );
    assert_eq!(mcp.secret_reply(2).await, json!({"status":"expired"}));
    assert_eq!(bounded(ready_child.read(&mut marker)).await.unwrap(), 0);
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
