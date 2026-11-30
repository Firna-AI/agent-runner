//! Secret approvals and backend tools through the runner server.

mod budget;
mod client;
mod containment;
mod lifecycle;
mod publication;
mod relay;

use std::collections::BTreeMap;
use std::sync::Arc;

use runner_core::protocol::backend_tools::ToolResult;
use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CallId, CommandId, RequestId, SecretName};
use runner_core::protocol::secrets::{SecretDeny, SecretGrant};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::{MemoryDisk, Services};
use runner_receiver::MemoryStore;
use serde_json::json;

use crate::support::{Host, ScriptedDriver, TOKEN, bounded, event, ready, send, stats, turn};

use self::client::Mcp;
use self::containment::{assert_scope_error, scope_available};

#[tokio::test]
async fn the_mcp_server_waits_for_approval_and_returns_only_filtered_output() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("first-root"), b"").unwrap();
    let disk = Arc::new(MemoryDisk::default());
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::configured(
        disk.clone(),
        Services {
            driver,
            ..Services::default()
        },
        |settings| settings.roots[0].path = root.path().to_owned(),
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "approve"))),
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

    let command = r#"touch ran; test -f first-root || exit 2; read line && exit 3; test -z "${EXTRA+x}" || exit 4; printf '%s' "$PREVIEW_TOKEN" >&2; awk 'BEGIN { for (i=0;i<65538;i++) printf "x" }'; printf '%s:%s' "$PREVIEW_TOKEN" "$MCP_TEST_ENV"; exit 7"#;
    mcp.call(
        2,
        "run_with_secrets",
        json!({"secrets":["PREVIEW_TOKEN"], "command":command, "reason":"Preview"}),
    )
    .await;
    let BuiltinEvent::SecretRequest(request) = event(&mut backend).await else {
        panic!("expected a request for approval");
    };
    assert_eq!(request.thread_id.as_str(), "thread");
    assert_eq!(request.turn_id.as_str(), "approve");
    assert_eq!(request.command, command);
    assert_eq!(request.reason.as_deref(), Some("Preview"));
    assert_eq!(request.expires_at.as_millis(), 90_123);

    let secret = "example-preview-secret";
    let values = BTreeMap::from([
        (
            SecretName::new("PREVIEW_TOKEN").unwrap(),
            SensitiveString::new(secret),
        ),
        (
            SecretName::new("EXTRA").unwrap(),
            SensitiveString::new("not-requested"),
        ),
    ]);
    bounded(backend.commands().grant_secrets(
        CommandId::new("approve-preview").unwrap(),
        &request,
        values,
    ))
    .await
    .unwrap();
    let reply = mcp.reply().await;
    assert_eq!(reply["id"], 2);
    let ran = scope_available();
    assert_eq!(reply["result"]["isError"], !ran);
    let result = reply["result"]["content"][0]["text"].as_str().unwrap();
    let saved = String::from_utf8(runner_core::Disk::load(&*disk).await.unwrap().unwrap()).unwrap();
    assert!(!saved.contains(secret));
    assert!(!saved.contains(mcp.key.expose()));
    assert_eq!(root.path().join("ran").exists(), ran);
    if ran {
        assert_filtered_output(result);
    } else {
        assert_scope_error(result);
    }
    mcp.close().await;
    host.shutdown().await;
}

fn assert_filtered_output(result: &str) {
    let result: serde_json::Value = serde_json::from_str(result).unwrap();
    assert_eq!(result["exitCode"], 7);
    let stdout = result["stdout"].as_str().unwrap();
    assert_eq!(stdout.len(), 65_536);
    assert_eq!(stdout.get(65_515..), Some("[redacted]:from-agent"));
    assert_eq!(
        stdout.get(..65_515).map(|prefix| prefix.trim_matches('x')),
        Some("")
    );
    assert_eq!(result["omittedStdoutBytes"], 23);
    assert_eq!(result["stderr"], "[redacted]");
    assert_eq!(result["omittedStderrBytes"], 0);
}

#[tokio::test]
async fn invalid_names_and_commands_with_values_are_refused_before_a_request() {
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
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "validate"))),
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

    for (id, secrets) in [(2, json!(["1BAD"])), (3, json!(["DUP", "DUP"]))] {
        mcp.call(
            id,
            "run_with_secrets",
            json!({"secrets":secrets, "command":"true"}),
        )
        .await;
        let reply = mcp.reply().await;
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["isError"], true);
    }
    mcp.call(
        4,
        "run_with_secrets",
        json!({"secrets":["PREVIEW_TOKEN"], "command":format!("echo {TOKEN}")}),
    )
    .await;
    let reply = mcp.reply().await;
    assert_eq!(reply["result"]["isError"], true);
    assert!(!reply.to_string().contains(TOKEN));
    send(&backend, stats("after-invalid-input")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    mcp.close().await;
    host.shutdown().await;
}

#[tokio::test]
async fn denial_and_incomplete_grants_return_without_running_a_command() {
    let root = tempfile::tempdir().unwrap();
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
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "deny"))),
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
    let args = json!({"secrets":["PREVIEW_TOKEN"], "command":"touch marker"});

    mcp.call(2, "run_with_secrets", args.clone()).await;
    let BuiltinEvent::SecretRequest(request) = event(&mut backend).await else {
        panic!("expected a request for approval");
    };
    send(
        &backend,
        BuiltinCommand::SecretDeny(SecretDeny {
            command_id: CommandId::new("deny-preview").unwrap(),
            request_id: request.request_id,
            message: Some(format!("Denied {TOKEN}")),
        }),
    )
    .await;
    assert_eq!(
        mcp.secret_reply(2).await,
        json!({"status":"denied", "message":"Denied [redacted]"})
    );

    mcp.call(3, "run_with_secrets", args).await;
    let BuiltinEvent::SecretRequest(request) = event(&mut backend).await else {
        panic!("expected a request for approval");
    };
    send(
        &backend,
        BuiltinCommand::SecretGrant(SecretGrant {
            command_id: CommandId::new("partial-preview-grant").unwrap(),
            request_id: request.request_id,
            values: BTreeMap::new(),
        }),
    )
    .await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::RunnerWarning(warning)
        if warning.diagnostic.code.as_str() == "invalid_grant")
    );
    assert_eq!(mcp.secret_reply(3).await, json!({"status":"denied"}));
    assert!(!root.path().join("marker").exists());
    mcp.close().await;
    host.shutdown().await;
}

#[tokio::test]
async fn unknown_answers_leave_the_outbox_and_output_filter_untouched() {
    let services = Services::default();
    let filter = services.filter.clone();
    let host = Host::spawn(Arc::new(MemoryDisk::default()), services);
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;

    send(
        &backend,
        BuiltinCommand::SecretGrant(SecretGrant {
            command_id: CommandId::new("grant").unwrap(),
            request_id: RequestId::new("unknown").unwrap(),
            values: BTreeMap::from([(
                SecretName::new("PREVIEW_TOKEN").unwrap(),
                SensitiveString::new("unused-example-value"),
            )]),
        }),
    )
    .await;
    send(
        &backend,
        BuiltinCommand::SecretDeny(SecretDeny {
            command_id: CommandId::new("deny").unwrap(),
            request_id: RequestId::new("unknown").unwrap(),
            message: None,
        }),
    )
    .await;
    send(
        &backend,
        BuiltinCommand::ToolResult(ToolResult {
            command_id: CommandId::new("result").unwrap(),
            call_id: CallId::new("unknown").unwrap(),
            text: "example result".to_owned(),
            is_error: None,
        }),
    )
    .await;
    send(&backend, stats("after-unknown-answers")).await;
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    assert_eq!(
        filter.text("unused-example-value").unwrap(),
        "unused-example-value"
    );
    host.shutdown().await;
}
