//! Immediate confirmations through the running CLI's shared stdio transport.

use std::os::fd::OwnedFd;
use std::os::unix::net;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_core::protocol::envelope::Confirm;
use runner_core::protocol::handshake::Welcome;
use runner_core::protocol::ids::CommandId;
use runner_core::protocol::wire::Count;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command as Process};
use tokio::time::timeout;

struct TestDirectory(PathBuf);

type Input = Box<dyn AsyncWrite + Unpin>;
type Output = Box<dyn AsyncRead + Unpin>;

#[derive(Debug, Clone, Copy)]
enum HostStdio {
    Pipes,
    Socket,
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn a_stdio_host_can_confirm_each_line_as_soon_as_it_reads_it() {
    let result = timeout(
        Duration::from_secs(5),
        exchange_confirmations(HostStdio::Pipes),
    )
    .await;
    assert!(matches!(&result, Ok(Ok(()))), "{result:?}");
}

#[tokio::test]
async fn a_stdio_host_can_confirm_lines_over_an_inherited_socket() {
    let result = timeout(
        Duration::from_secs(5),
        exchange_confirmations(HostStdio::Socket),
    )
    .await;
    assert!(matches!(&result, Ok(Ok(()))), "{result:?}");
}

async fn exchange_confirmations(channel: HostStdio) -> std::io::Result<()> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("stdio-confirm-{channel:?}-{}", std::process::id()));
    std::fs::create_dir_all(&directory)?;
    let directory = TestDirectory(directory);
    let config = directory.0.join("runner.toml");
    let roots = toml::Value::String(directory.0.display().to_string());
    std::fs::write(
        &config,
        format!(
            "[runner]\nid = \"pipe-test\"\nstate_file = \"state.json\"\n\
             [connection]\ntransport = \"stdio\"\n\
             [[roots]]\nid = \"repo\"\npath = {roots}\n"
        ),
    )?;
    let (process, mut input, output) = {
        let mut command = Process::new(env!("CARGO_BIN_EXE_agent-runner"));
        command
            .args(["run", "--config"])
            .arg(config)
            .current_dir(&directory.0)
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        channel.start(&mut command)?
    };
    let mut output = BufReader::new(output).lines();
    let line = output.next_line().await?.unwrap();
    let Message::Hello(hello) = codec::decode(line.as_bytes()).unwrap() else {
        panic!("expected hello");
    };
    send(
        &mut input,
        Message::Welcome(Welcome {
            protocol_version: hello.protocol_version,
            accepted_protocol_versions: vec![hello.protocol_version],
            stream_id: hello.stream_id.clone(),
            confirmed_through: Count::ZERO,
            capabilities: Vec::new(),
            extensions: Vec::new(),
            tools: Vec::new(),
            command_budget: None,
        }),
    )
    .await?;

    let mut seen = Vec::new();
    for number in 1..=12 {
        if number > 3 {
            send(
                &mut input,
                Message::Command(Command::Builtin(BuiltinCommand::StatsRead(
                    CommandIdentity {
                        command_id: CommandId::new(format!("stats-{number}")).unwrap(),
                    },
                ))),
            )
            .await?;
        }
        let Some(line) = output.next_line().await? else {
            break;
        };
        let Message::Event(event) = codec::decode(line.as_bytes()).unwrap() else {
            panic!("expected event");
        };
        seen.push(event.header.event_number.get());
        send(
            &mut input,
            Message::Confirm(Confirm {
                stream_id: hello.stream_id.clone(),
                through_event_number: Count::new(event.header.event_number.get()).unwrap(),
            }),
        )
        .await?;
    }
    drop(input);
    let result = process.wait_with_output().await?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(seen, (1..=12).collect::<Vec<_>>());
    Ok(())
}

impl HostStdio {
    fn start(self, command: &mut Process) -> std::io::Result<(Child, Input, Output)> {
        match self {
            Self::Pipes => {
                let mut child = command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()?;
                let input = child.stdin.take().unwrap();
                let output = child.stdout.take().unwrap();
                Ok((child, Box::new(input), Box::new(output)))
            }
            Self::Socket => {
                let (host, child) = net::UnixStream::pair()?;
                let child = command
                    .stdin(Stdio::from(OwnedFd::from(child.try_clone()?)))
                    .stdout(Stdio::from(OwnedFd::from(child)))
                    .spawn()?;
                host.set_nonblocking(true)?;
                let (output, input) = UnixStream::from_std(host)?.into_split();
                Ok((child, Box::new(input), Box::new(output)))
            }
        }
    }
}

async fn send(input: &mut Input, message: Message) -> std::io::Result<()> {
    let mut bytes = codec::encode(&message).unwrap();
    bytes.push(b'\n');
    input.write_all(&bytes).await
}
