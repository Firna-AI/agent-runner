//! Backend tool discovery uses the welcome of the process's start.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use runner_core::protocol::backend_tools::BackendTool;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::handshake::Hello;
use runner_core::protocol::ids::{BackendToolName, CommandId};
use runner_core::protocol::sensitive::{JsonObject, SensitiveString};
use runner_core::{MemoryDisk, Services, async_trait};
use runner_receiver::{Acceptance, MemoryStore, Receiver, WelcomeOptions};
use serde_json::{Value, json};

use crate::support::{
    Host, ScriptedDriver, TOKEN, bounded, control, event, ready, send, stats, turn,
};

use super::client::Mcp;

pub(super) struct Offer(pub(super) &'static str);

#[async_trait]
impl Acceptance for Offer {
    async fn accept(&self, _: &Hello, _: Option<&SensitiveString>) -> Option<WelcomeOptions> {
        let schema = if self.0 == "lookup-new" {
            json!({"type":"object", "properties":{"query":{"type":"string"}}})
        } else {
            json!({"type":"object", "properties":{"limit":{"type":"integer", "minimum":918273}}})
        };
        Some(WelcomeOptions {
            tools: vec![BackendTool {
                name: BackendToolName::new(self.0).unwrap(),
                description: "Find a record.".to_owned(),
                input_schema: serde_json::from_value::<JsonObject>(schema).unwrap(),
            }],
            ..WelcomeOptions::default()
        })
    }
}

#[tokio::test]
async fn backend_tools_use_the_process_catalog_and_correlate_replies_across_reconnect() {
    let (driver, mut starts) = ScriptedDriver::new();
    let store = Arc::new(MemoryStore::default());
    let services = Services {
        driver,
        ..Services::default()
    };
    services
        .filter
        .register_secret(&SensitiveString::new("918273"))
        .unwrap();
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let mut backend = bounded(Receiver::accept(
        host.pipe(),
        None,
        store.clone(),
        &Offer("lookup"),
    ))
    .await
    .unwrap();
    ready(&mut backend).await;
    let first = turn("thread-a", "first");
    send(&backend, BuiltinCommand::Turn(Box::new(first.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    let socket = start.request.runner_mcp.socket_path().to_owned();
    assert_eq!(
        std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(socket.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let mut first_mcp = Mcp::start(&start.request.runner_mcp);
    let mut unknown = Mcp::using_key(
        &start.request.runner_mcp,
        SensitiveString::new("00000000-0000-4000-8000-000000000123"),
    );
    let _first_agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    first_mcp.initialize().await;
    unknown.initialize().await;
    assert_eq!(unknown.list(2).await["error"]["code"], -32603);
    unknown.close().await;

    let input = json!({"query": ["first", TOKEN, 918273, 42]});
    first_mcp.call(3, "lookup", input).await;
    let BuiltinEvent::ToolCall(first_call) = event(&mut backend).await else {
        panic!("expected the first backend tool call");
    };
    assert_eq!(first_call.thread_id, first.thread_id);
    assert_eq!(first_call.turn_id, first.turn_id);
    assert_eq!(
        first_call.input.fields()["query"],
        json!(["first", "[redacted]", "[redacted]", 42])
    );
    drop(backend);
    host.allow_reconnect();

    let mut backend = bounded(Receiver::accept(
        host.pipe(),
        None,
        store,
        &Offer("lookup-new"),
    ))
    .await
    .unwrap();
    ready(&mut backend).await;
    let second = turn("thread-b", "second");
    send(&backend, BuiltinCommand::Turn(Box::new(second.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    let mut second_mcp = Mcp::start(&start.request.runner_mcp);
    assert_ne!(first_mcp.key.expose(), second_mcp.key.expose());
    let _second_agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    second_mcp.initialize().await;
    let old_tools = first_mcp.list(4).await;
    let new_tools = second_mcp.list(2).await;
    assert_eq!(names(&old_tools), ["run_with_secrets", "lookup"]);
    assert_eq!(names(&new_tools), ["run_with_secrets", "lookup-new"]);
    assert_eq!(
        old_tools["result"]["tools"][1]["inputSchema"],
        json!({"type":"object"})
    );
    assert_eq!(
        new_tools["result"]["tools"][1]["inputSchema"],
        json!({"type":"object", "properties":{"query":{"type":"string"}}})
    );
    second_mcp.call(3, "lookup-new", json!({})).await;
    let BuiltinEvent::ToolCall(second_call) = event(&mut backend).await else {
        panic!("expected the second backend tool call");
    };
    assert_eq!(second_call.thread_id, second.thread_id);
    assert_eq!(second_call.turn_id, second.turn_id);
    assert_ne!(first_call.call_id, second_call.call_id);
    let commands = backend.commands();
    bounded(commands.reply_to_tool(
        CommandId::new("answer-second").unwrap(),
        &second_call,
        "second result".to_owned(),
        false,
    ))
    .await
    .unwrap();
    bounded(commands.reply_to_tool(
        CommandId::new("answer-first").unwrap(),
        &first_call,
        format!("Unavailable: {TOKEN}"),
        true,
    ))
    .await
    .unwrap();
    let reply = second_mcp.reply().await;
    assert_eq!(reply["id"], 3);
    assert_eq!(
        reply["result"],
        json!({"isError":false,"content":[{"type":"text","text":"second result"}]})
    );
    let reply = first_mcp.reply().await;
    assert_eq!(reply["id"], 3);
    assert_eq!(
        reply["result"],
        json!({"isError":true,"content":[{"type":"text","text":"Unavailable: [redacted]"}]})
    );

    send(&backend, BuiltinCommand::Stop(control("end-first", &first))).await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.turn.turn_id == first.turn_id)
    );
    assert_eq!(first_mcp.list(5).await["error"]["code"], -32603);
    assert_eq!(
        names(&second_mcp.list(4).await),
        ["run_with_secrets", "lookup-new"]
    );
    first_mcp.close().await;
    second_mcp.close().await;
    host.shutdown().await;
    assert!(!socket.exists());
}

fn names(reply: &Value) -> Vec<&str> {
    reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn closing_mcp_input_cancels_an_unanswered_backend_call() {
    let (driver, mut starts) = ScriptedDriver::new();
    let services = Services {
        driver,
        ..Services::default()
    };
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let mut backend = bounded(Receiver::accept(
        host.pipe(),
        None,
        Arc::new(MemoryStore::default()),
        &Offer("lookup"),
    ))
    .await
    .unwrap();
    ready(&mut backend).await;
    let turn = turn("thread", "closing-proxy");
    send(&backend, BuiltinCommand::Turn(Box::new(turn))).await;
    let start = bounded(starts.recv()).await.unwrap();
    let mut mcp = Mcp::start(&start.request.runner_mcp);
    let _agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    mcp.initialize().await;
    mcp.call(2, "lookup", json!({})).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::ToolCall(_)
    ));

    mcp.close().await;
    send(&backend, stats("after-proxy-eof")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    host.shutdown().await;
}
