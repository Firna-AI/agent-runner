//! An approved run returns redacted output and keeps the tail of each stream.

use std::collections::BTreeMap;
use std::sync::Arc;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, SecretName};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::{MemoryDisk, Services};
use runner_receiver::MemoryStore;
use serde_json::json;

use crate::support::{Host, ScriptedDriver, bounded, event, ready, send, turn};

use super::super::client::Mcp;
use super::require_scope;

#[tokio::test]
#[ignore = "requires writable cgroup v2 delegation with cgroup.kill"]
async fn the_mcp_server_waits_for_approval_and_returns_only_filtered_output() {
    require_scope();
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
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let result = reply["result"]["content"][0]["text"].as_str().unwrap();
    let saved = String::from_utf8(runner_core::Disk::load(&*disk).await.unwrap().unwrap()).unwrap();
    assert!(!saved.contains(secret));
    assert!(!saved.contains(mcp.key.expose()));
    assert!(root.path().join("ran").exists());
    assert_filtered_output(result);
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
