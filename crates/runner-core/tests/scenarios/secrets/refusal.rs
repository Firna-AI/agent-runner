//! An approved command needs an enforceable scope before it can start.

use std::collections::BTreeMap;
use std::sync::Arc;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, SecretName};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::{Disk, MemoryDisk, Services};
use runner_receiver::MemoryStore;
use serde_json::json;

use crate::support::{Host, ScriptedDriver, bounded, event, ready, send, turn};

use super::client::Mcp;

#[tokio::test]
#[cfg_attr(
    target_os = "linux",
    ignore = "requires a Linux cgroup without delegation"
)]
async fn an_approved_command_is_refused_without_an_enforceable_scope() {
    let root = tempfile::tempdir().unwrap();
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
        BuiltinCommand::Turn(Box::new(turn("thread", "no-scope"))),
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
        json!({"secrets":["PREVIEW_TOKEN"], "command":"touch ran"}),
    )
    .await;
    let BuiltinEvent::SecretRequest(request) = event(&mut backend).await else {
        panic!("expected an approval request");
    };
    let secret = "example-preview-secret";
    bounded(backend.commands().grant_secrets(
        CommandId::new("approve-no-scope").unwrap(),
        &request,
        BTreeMap::from([(
            SecretName::new("PREVIEW_TOKEN").unwrap(),
            SensitiveString::new(secret),
        )]),
    ))
    .await
    .unwrap();
    let reply = mcp.reply().await;
    assert_eq!(reply["id"], 2);
    assert_eq!(reply["result"]["isError"], true);
    #[cfg(target_os = "linux")]
    let expected = "[runner-core/mcp] approved commands require writable cgroup v2 delegation with cgroup.kill";
    #[cfg(not(target_os = "linux"))]
    let expected =
        "[runner-core/mcp] approved commands with secrets are unavailable on this platform";
    assert_eq!(reply["result"]["content"][0]["text"], expected);
    assert!(!root.path().join("ran").exists());
    let saved = String::from_utf8(disk.load().await.unwrap().unwrap()).unwrap();
    assert!(!saved.contains(secret));
    assert!(!saved.contains(mcp.key.expose()));
    mcp.close().await;
    host.shutdown().await;
}
