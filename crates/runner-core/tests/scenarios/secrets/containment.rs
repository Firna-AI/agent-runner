//! An approved command keeps its descendants inside the run's lifetime.

use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use std::{env, future};

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::{CommandId, SecretName};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::{MemoryDisk, Services};
use runner_receiver::{MemoryStore, Receiver};
use rustix::process::Signal;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::pipe::{OpenOptions, Receiver as PipeReader, Sender};
use tokio::process::Command;
use tokio::time::timeout;

use crate::support::{AgentPeer, Host, ScriptedDriver, bounded, control, event, ready, send, turn};

use super::client::Mcp;

const CRASH_TEST: &str = "scenarios::secrets::containment::runner_sigkill_ends_the_approved_scope";
const CRASH_DIRECTORY: &str = "APPROVED_SCOPE_CRASH_TEST_DIRECTORY";

pub(super) fn assert_scope_error(result: &str) {
    assert_eq!(
        result,
        "[runner-core/mcp] approved commands require writable cgroup v2 delegation with cgroup.kill"
    );
}

#[cfg(target_os = "linux")]
pub(super) fn scope_available() -> bool {
    use std::fs;
    use std::io::Write;
    use std::path::Component;

    let Some(group) = fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|groups| {
            let group = Path::new(groups.lines().find_map(|line| line.strip_prefix("0::"))?);
            let group = group.strip_prefix("/").ok()?;
            group
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
                .then(|| Path::new("/sys/fs/cgroup").join(group))
        })
    else {
        return false;
    };
    let probe = group.join(format!("approved-scope-probe-{}", uuid::Uuid::new_v4()));
    if fs::create_dir(&probe).is_err() {
        return false;
    }
    let kill = fs::OpenOptions::new()
        .write(true)
        .open(probe.join("cgroup.kill"))
        .and_then(|mut file| file.write_all(b"1"));
    fs::remove_dir(&probe).unwrap();
    kill.is_ok()
}

#[cfg(target_os = "macos")]
pub(super) fn scope_available() -> bool {
    true
}

fn needs_scope() -> bool {
    let available = scope_available();
    if !available {
        eprintln!(
            "Skipped process cleanup assertions. Run this test in a delegated cgroup v2 unit."
        );
    }
    available
}

#[tokio::test]
async fn runner_sigkill_ends_the_approved_scope() {
    if let Some(directory) = env::var_os(CRASH_DIRECTORY) {
        let _runner = launch(Path::new(&directory), "wait").await;
        future::pending::<()>().await;
    }
    if !needs_scope() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let descendant = BlockedDescendant::new(root.path()).await;
    let mut runner = Command::new(env::current_exe().unwrap())
        .args(["--exact", CRASH_TEST])
        .env(CRASH_DIRECTORY, root.path())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let descendant = descendant.ready().await;
    runner.start_kill().unwrap();
    assert_eq!(
        bounded(runner.wait()).await.unwrap().signal(),
        Some(Signal::KILL.as_raw())
    );
    descendant.assert_terminated().await;
}

#[tokio::test]
async fn shell_exit_ends_the_approved_scope_and_releases_captured_output() {
    if !needs_scope() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let descendant = BlockedDescendant::new(root.path()).await;
    let finish = r#"read -r line <exit.fifo; printf '%s' "$PREVIEW_TOKEN"; exit 7"#;
    let (host, _backend, mut mcp, _agent) = launch(root.path(), finish).await;
    let mut descendant = descendant.ready().await;
    descendant.finish_shell().await;
    descendant.assert_terminated().await;
    let reply = mcp.secret_reply(2).await;
    assert_eq!(reply["exitCode"], 7);
    assert_eq!(reply["stdout"], "[redacted]");
    mcp.close().await;
    host.shutdown().await;
}

#[tokio::test]
async fn stop_terminates_the_approved_scope() {
    if !needs_scope() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let descendant = BlockedDescendant::new(root.path()).await;
    let (host, mut backend, mut mcp, _agent) = launch(root.path(), "wait").await;
    let descendant = descendant.ready().await;
    let stop = control("stop-now", &turn("thread", "containment"));
    send(&backend, BuiltinCommand::Stop(stop)).await;
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end) if end.state == TurnEndState::Stopped)
    );
    assert_eq!(mcp.secret_reply(2).await, json!({"status":"expired"}));
    descendant.assert_terminated().await;
    mcp.close().await;
    host.shutdown().await;
}

#[tokio::test]
async fn a_disconnected_tool_peer_ends_the_approved_scope() {
    if !needs_scope() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let descendant = BlockedDescendant::new(root.path()).await;
    let (host, _backend, mcp, _agent) = launch(root.path(), "wait").await;
    let descendant = descendant.ready().await;
    mcp.close().await;
    descendant.assert_terminated().await;
    host.shutdown().await;
}

async fn launch(root: &Path, finish: &str) -> (Host, Receiver, Mcp, AgentPeer) {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::configured(
        Arc::new(MemoryDisk::default()),
        Services {
            driver,
            ..Services::default()
        },
        |settings| settings.roots[0].path = root.to_owned(),
    );
    let mut backend = host.backend(Arc::new(MemoryStore::default())).await;
    ready(&mut backend).await;
    send(
        &backend,
        BuiltinCommand::Turn(Box::new(turn("thread", "containment"))),
    )
    .await;
    let start = bounded(starts.recv()).await.unwrap();
    let mut mcp = Mcp::start(&start.request.runner_mcp);
    let agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    mcp.initialize().await;
    let descendant = if cfg!(target_os = "linux") {
        r#"setsid /bin/sh -c 'exec 4<hold.fifo; printf r >&3; read -r line <&4' 3>ready.fifo &"#
    } else {
        r#"(exec 4<hold.fifo; printf r >&3; read -r line <&4) 3>ready.fifo &"#
    };
    mcp.call(
        2,
        "run_with_secrets",
        json!({"secrets":["PREVIEW_TOKEN"], "command":format!("{descendant} {finish}")}),
    )
    .await;
    let BuiltinEvent::SecretRequest(request) = event(&mut backend).await else {
        panic!("expected an approval request");
    };
    bounded(backend.commands().grant_secrets(
        CommandId::new("approve-scope").unwrap(),
        &request,
        BTreeMap::from([(
            SecretName::new("PREVIEW_TOKEN").unwrap(),
            SensitiveString::new("approved-containment-test-value"),
        )]),
    ))
    .await
    .unwrap();
    (host, backend, mcp, agent)
}

struct BlockedDescendant {
    ready: PipeReader,
    ready_guard: Sender,
    _hold: Sender,
    hold_guard: PipeReader,
    exit: Sender,
    exit_guard: PipeReader,
}

struct ReadyDescendant {
    output: PipeReader,
    _hold: Sender,
    exit: Sender,
    _exit_guard: PipeReader,
}

impl BlockedDescendant {
    async fn new(root: &Path) -> Self {
        let ready = root.join("ready.fifo");
        let hold = root.join("hold.fifo");
        let exit = root.join("exit.fifo");
        let status = bounded(Command::new("mkfifo").args([&ready, &hold, &exit]).status())
            .await
            .unwrap();
        assert!(status.success());
        let pipes = OpenOptions::new();
        Self {
            ready: pipes.open_receiver(&ready).unwrap(),
            ready_guard: pipes.open_sender(&ready).unwrap(),
            hold_guard: pipes.open_receiver(&hold).unwrap(),
            _hold: pipes.open_sender(&hold).unwrap(),
            exit_guard: pipes.open_receiver(&exit).unwrap(),
            exit: pipes.open_sender(&exit).unwrap(),
        }
    }

    async fn ready(mut self) -> ReadyDescendant {
        let mut marker = [0];
        assert_eq!(bounded(self.ready.read(&mut marker)).await.unwrap(), 1);
        assert_eq!(&marker, b"r");
        drop(self.ready_guard);
        drop(self.hold_guard);
        ReadyDescendant {
            output: self.ready,
            _hold: self._hold,
            exit: self.exit,
            _exit_guard: self.exit_guard,
        }
    }
}

impl ReadyDescendant {
    async fn finish_shell(&mut self) {
        bounded(self.exit.write_all(b"exit\n")).await.unwrap();
    }

    async fn assert_terminated(mut self) {
        let mut marker = [0];
        let result = timeout(Duration::from_secs(10), self.output.read(&mut marker)).await;
        assert!(
            matches!(result, Ok(Ok(0))),
            "descendant still holds its output pipe: {result:?}"
        );
    }
}
