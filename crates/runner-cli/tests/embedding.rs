//! Check the library and the shipped CLI over stdio.

mod support;

use std::env;
use std::fs;
use std::future::Future;
use std::io::{ErrorKind, Read};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use runner_cli::{AgentProcesses, Composition};
#[cfg(target_os = "linux")]
use runner_core::protocol::handshake::{
    Capability, KnownCapability, PROTOCOL_VERSION, ProtocolVersion, Release,
};
#[cfg(target_os = "linux")]
use runner_core::protocol::wire::PositiveCount;
#[cfg(target_os = "linux")]
use runner_core::{CheckOutcome, Settings, UpdateError, Updater};
use runner_core::{Connected, Connector, Error, HelperCommands, OutputFilter, Runner, async_trait};
use runner_transport::{Transport, stdio};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex, split};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::oneshot;

use support::{ClaudeFixture, bounded, drain, run_turn, start_turn};
#[cfg(target_os = "linux")]
use support::{read_hello, welcome_and_wait_ready};

struct HostConnector(Mutex<Option<DuplexStream>>);

impl HostConnector {
    fn pair() -> (Arc<Self>, Box<dyn Transport>) {
        let (runner, backend) = duplex(65536);
        let (input, output) = split(backend);
        (
            Arc::new(Self(Mutex::new(Some(runner)))),
            stdio::attach(input, output),
        )
    }
}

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
    let (connector, transport) = HostConnector::pair();
    let helpers = HelperCommands::new("/opt/host/bin/host".into())
        .with_mcp_args(["agent", "--runner-helper", "mcp"])
        .with_git_credential_args(["agent", "--runner-helper", "git-credential"]);
    let filter = Arc::new(OutputFilter::default());
    let composition =
        Composition::new(fixture.settings(), connector, helpers).with_filter(filter.clone());

    run_embedded(
        composition,
        &*transport,
        run_turn(&*transport, "http://127.0.0.1:9/v1/git/credential"),
    )
    .await;
    fixture.assert_helpers(
        "/opt/host/bin/host",
        &["agent", "--runner-helper", "mcp"],
        "!'/opt/host/bin/host' 'agent' '--runner-helper' 'git-credential'",
    );
    assert_eq!(filter.text("fixture-turn-token").unwrap(), "[redacted]");
}

#[tokio::test]
async fn embedded_runner_force_stop_ends_the_hosts_agent_process() {
    let fixture = ClaudeFixture::new();
    let listener = fixture.listen_for_held_turn();
    let (connector, transport) = HostConnector::pair();
    let processes = AgentProcesses::default();
    let composition = Composition::new(
        fixture.settings(),
        connector,
        HelperCommands::new("host".into()),
    )
    .with_agent_processes(processes.clone());

    run_embedded(composition, &*transport, async {
        start_turn(&*transport, "http://127.0.0.1:9/v1/git/credential").await;
        let (witness, _) = listener.accept().await.unwrap();
        let mut witness = witness.into_std().unwrap();
        let mut byte = [0];
        assert_eq!(
            witness.read(&mut byte).map_err(|error| error.kind()),
            Err(ErrorKind::WouldBlock)
        );

        processes.force_stop().await;

        assert_eq!(
            witness.read(&mut byte).map_err(|error| error.kind()),
            Ok(0),
            "the embedded runner's agent still holds its connection"
        );
    })
    .await;
}

async fn run_embedded(
    composition: Composition,
    transport: &dyn Transport,
    exchange: impl Future<Output = ()>,
) {
    let (stop, shutdown) = oneshot::channel();
    let (result, ()) = bounded(async {
        tokio::join!(
            Box::new(composition).run(Box::pin(async { shutdown.await.unwrap() })),
            async {
                exchange.await;
                stop.send(()).unwrap();
                drain(transport).await;
            },
        )
    })
    .await;
    result.unwrap();
}

#[tokio::test]
async fn agent_runner_binary_uses_its_own_helper_subcommands() {
    let fixture = ClaudeFixture::with_git_credential_fill();
    let gateway = bounded(TcpListener::bind("127.0.0.1:0")).await.unwrap();
    let git_credential_url = format!("http://{}/v1/git/credential", gateway.local_addr().unwrap());
    let executable = fs::canonicalize(env!("CARGO_BIN_EXE_agent-runner")).unwrap();
    let (backend, child_socket) = UnixStream::pair().unwrap();
    let closer = backend.try_clone().unwrap();
    backend.set_nonblocking(true).unwrap();
    let (input, output) = tokio::net::UnixStream::from_std(backend)
        .unwrap()
        .into_split();
    let transport = stdio::attach(input, output);
    let child = Command::new(&executable)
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
        let ((), output) = tokio::join!(serve_git_credential(gateway), async {
            run_turn(&*transport, &git_credential_url).await;
            let credential = fixture.git_credential_output();
            assert_eq!(
                credential,
                "protocol=https\nhost=github.com\nusername=x-access-token\npassword=fixture-github-token\n"
            );
            closer.shutdown(Shutdown::Write).unwrap();
            drain(&*transport).await;
            child.wait_with_output().await.unwrap()
        });
        output
    })
    .await;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let program = executable.to_str().unwrap();
    fixture.assert_helpers(
        program,
        &["mcp"],
        &format!("!'{}' 'git-credential'", program.replace('\'', "'\\''")),
    );
}

async fn serve_git_credential(listener: TcpListener) {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut lines = BufReader::new(&mut stream).lines();
    let request = lines.next_line().await.unwrap();
    assert_eq!(request.as_deref(), Some("POST /v1/git/credential HTTP/1.1"));

    let mut authorization = Vec::new();
    loop {
        let line = lines
            .next_line()
            .await
            .unwrap()
            .expect("incomplete HTTP headers");
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').expect("expected an HTTP header");
        if name.eq_ignore_ascii_case("authorization") {
            authorization.push(value.trim().to_owned());
        }
    }
    assert_eq!(authorization, ["Bearer fixture-turn-token"]);

    let body = r#"{"token":"fixture-github-token"}"#;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct ObservedUpdater(Mutex<Vec<Vec<ProtocolVersion>>>);

#[cfg(target_os = "linux")]
#[async_trait]
impl Updater for ObservedUpdater {
    fn available(&self) -> bool {
        true
    }

    async fn check(&self) -> Result<CheckOutcome, UpdateError> {
        Ok(CheckOutcome::Complete)
    }

    async fn welcome(&self, accepted: &[ProtocolVersion]) -> Result<(), UpdateError> {
        self.0.lock().unwrap().push(accepted.to_vec());
        Ok(())
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn embedded_runner_advertises_the_host_release_and_passes_welcome_to_its_updater() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let settings: Settings = toml::from_str(&format!(
        "[runner]\nid = 'update-test'\nstate_file = {state}\n\
         [update]\nenabled = true\n\
         [[roots]]\nid = 'repo'\npath = {root}\n",
        state = toml::Value::String(root.join("state.json").display().to_string()),
        root = toml::Value::String(root.display().to_string()),
    ))
    .unwrap();
    let release = Release {
        version: "9.9.9".into(),
        target: "host-target".into(),
        features: vec!["host".into()],
    };
    let updater = Arc::new(ObservedUpdater::default());
    let (connector, transport) = HostConnector::pair();
    let composition = Composition::new(settings, connector, HelperCommands::new("host".into()))
        .with_updater(updater.clone())
        .with_release(release.clone());
    let accepted = [
        ProtocolVersion::new(PositiveCount::new(2).unwrap()),
        PROTOCOL_VERSION,
    ];

    run_embedded(composition, &*transport, async {
        let hello = read_hello(&*transport).await;
        assert_eq!(hello.release, release);
        assert_eq!(
            hello.capabilities,
            [
                Capability::Known(KnownCapability::Update),
                Capability::Known(KnownCapability::MessageNotices),
            ]
        );
        welcome_and_wait_ready(&*transport, &hello, accepted.to_vec()).await;
        assert_eq!(*updater.0.lock().unwrap(), [accepted.to_vec()]);
    })
    .await;
}
