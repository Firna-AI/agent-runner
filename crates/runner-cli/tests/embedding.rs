//! Run a turn through the library and the shipped CLI over stdio.

mod support;

use std::env;
use std::fs;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use runner_cli::Composition;
use runner_core::{Connected, Connector, Error, HelperCommands, Runner, async_trait};
use runner_transport::stdio;
use tokio::io::{DuplexStream, duplex, split};
use tokio::process::Command;
use tokio::sync::oneshot;

use support::{ClaudeFixture, bounded, drain, run_turn};

struct HostConnector(Mutex<Option<DuplexStream>>);

#[async_trait]
impl Connector for HostConnector {
    async fn connect(&self) -> Result<Connected, Error> {
        let stream = self
            .0
            .lock()
            .unwrap()
            .take()
            .expect("expected one connection");
        let (input, output) = split(stream);
        Ok(Connected {
            transport: stdio::attach(input, output),
            bearer: None,
            shutdown_on_eof: true,
        })
    }
}

#[tokio::test]
async fn embedded_runner_uses_the_host_connector_and_helper_arguments() {
    let fixture = ClaudeFixture::new();
    let (runner, backend) = duplex(65536);
    let connector = Arc::new(HostConnector(Mutex::new(Some(runner))));
    let helpers = HelperCommands::new("/opt/host/bin/host".into())
        .with_mcp_args(["agent", "--runner-helper", "mcp"])
        .with_git_credential_args(["agent", "--runner-helper", "git-credential"]);
    let composition = Composition::new(fixture.settings(), connector, helpers);

    let (input, output) = split(backend);
    let transport = stdio::attach(input, output);
    let (stop, shutdown) = oneshot::channel();
    let (result, ()) = bounded(async {
        tokio::join!(
            Box::new(composition).run(Box::pin(async { shutdown.await.unwrap() })),
            async {
                run_turn(&*transport).await;
                stop.send(()).unwrap();
                drain(&*transport).await;
            },
        )
    })
    .await;
    result.unwrap();
    fixture.assert_helpers(
        "/opt/host/bin/host",
        &["agent", "--runner-helper", "mcp"],
        "!'/opt/host/bin/host' 'agent' '--runner-helper' 'git-credential'",
    );
}

#[tokio::test]
async fn agent_runner_binary_uses_its_own_helper_subcommands() {
    let fixture = ClaudeFixture::new();
    let executable = env!("CARGO_BIN_EXE_agent-runner");
    let (backend, child_socket) = UnixStream::pair().unwrap();
    let closer = backend.try_clone().unwrap();
    backend.set_nonblocking(true).unwrap();
    let (input, output) = tokio::net::UnixStream::from_std(backend)
        .unwrap()
        .into_split();
    let transport = stdio::attach(input, output);
    let child = Command::new(executable)
        .args(["run", "--config"])
        .arg(fixture.config_path())
        .env_clear()
        .env("PATH", env::var_os("PATH").expect("Python must be on PATH"))
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .stdin(Stdio::from(OwnedFd::from(
            child_socket.try_clone().unwrap(),
        )))
        .stdout(Stdio::from(OwnedFd::from(child_socket)))
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let output = bounded(async {
        run_turn(&*transport).await;
        closer.shutdown(Shutdown::Write).unwrap();
        drain(&*transport).await;
        child.wait_with_output().await.unwrap()
    })
    .await;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let program = fs::canonicalize(executable).unwrap();
    let program = program.to_str().unwrap();
    fixture.assert_helpers(
        program,
        &["mcp"],
        &format!("!'{}' 'git-credential'", program.replace('\'', "'\\''")),
    );
}
