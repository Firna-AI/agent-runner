//! Immediate confirmations through the running CLI's shared stdio transport.

use std::os::fd::OwnedFd;
use std::os::unix::net;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_core::protocol::envelope::Confirm;
use runner_core::protocol::handshake::{Hello, Welcome};
use runner_core::protocol::ids::CommandId;
use runner_core::protocol::wire::Count;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::process::{Child, Command as Process};
use tokio::time::timeout;

struct TestDirectory(PathBuf);

type Input = Box<dyn AsyncWrite + Unpin>;
type Output = Box<dyn AsyncRead + Unpin>;
type Messages = Lines<BufReader<Output>>;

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

#[tokio::test]
async fn a_stdio_rotation_saves_the_stream_and_exits_before_another_hello() {
    timeout(Duration::from_secs(15), async {
        let directory = TestDirectory::new("ahead").unwrap();
        let old = request_restart(&directory, 2, None).await;
        let (process, mut input, mut output) = directory.start(HostStdio::Pipes).unwrap();
        let hello = read_hello(&mut output).await.unwrap();
        assert_ne!(hello.stream_id, old.stream_id);
        send(&mut input, welcome(&hello, Count::ZERO))
            .await
            .unwrap();
        let first = output.next_line().await.unwrap().unwrap();
        assert!(
            matches!(codec::decode(first.as_bytes()).unwrap(), Message::Event(event)
            if event.header.stream_id == hello.stream_id && event.header.event_number.get() == 1)
        );
        drop(input);
        assert!(process.wait_with_output().await.unwrap().status.success());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_lower_stdio_cursor_exits_and_the_relaunched_runner_replays_the_suffix() {
    timeout(Duration::from_secs(15), async {
        let directory = TestDirectory::new("lower").unwrap();
        let (process, mut input, mut output) = directory.start(HostStdio::Pipes).unwrap();
        let hello = read_hello(&mut output).await.unwrap();
        send(&mut input, welcome(&hello, Count::ZERO)).await.unwrap();
        assert!(output.next_line().await.unwrap().is_some());
        send(&mut input, Message::Confirm(Confirm {
            stream_id: hello.stream_id.clone(),
            through_event_number: Count::new(1).unwrap(),
        })).await.unwrap();
        let second = output.next_line().await.unwrap().unwrap();
        let Message::Event(carried) = codec::decode(second.as_bytes()).unwrap() else {
            panic!("expected an unconfirmed event");
        };
        assert_eq!(carried.header.event_number.get(), 2);
        drop(input);
        assert!(process.wait_with_output().await.unwrap().status.success());

        request_restart(&directory, 0, Some(&hello)).await;
        let (process, mut input, mut output) = directory.start(HostStdio::Pipes).unwrap();
        let fresh = read_hello(&mut output).await.unwrap();
        assert_ne!(fresh.stream_id, hello.stream_id);
        send(&mut input, welcome(&fresh, Count::ZERO)).await.unwrap();
        let first = output.next_line().await.unwrap().unwrap();
        assert!(matches!(codec::decode(first.as_bytes()).unwrap(), Message::Event(event)
            if event.header.stream_id == fresh.stream_id && event.header.event_number.get() == 1
            && event.header.occurred_at == carried.header.occurred_at && event.event == carried.event));
        drop(input);
        assert!(process.wait_with_output().await.unwrap().status.success());
    }).await.unwrap();
}

async fn request_restart(
    directory: &TestDirectory,
    through: u64,
    expected: Option<&Hello>,
) -> Hello {
    let (process, mut input, mut output) = directory.start(HostStdio::Pipes).unwrap();
    let hello = read_hello(&mut output).await.unwrap();
    assert!(expected.is_none_or(|old| old.stream_id == hello.stream_id));
    send(&mut input, welcome(&hello, Count::new(through).unwrap()))
        .await
        .unwrap();
    let after_welcome = output.next_line().await.unwrap();
    assert!(
        after_welcome.is_none(),
        "expected EOF after rotation, got {after_welcome:?}"
    );
    let result = process.wait_with_output().await.unwrap();
    assert_eq!(
        result.status.code(),
        Some(75),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    hello
}

impl TestDirectory {
    fn new(name: &str) -> std::io::Result<Self> {
        let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("stdio-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&directory)?;
        let roots = toml::Value::String(directory.display().to_string());
        std::fs::write(
            directory.join("runner.toml"),
            format!(
                "[runner]\nid = \"pipe-test\"\nstate_file = \"state.json\"\n\
                 [connection]\ntransport = \"stdio\"\n\
                 [[roots]]\nid = \"repo\"\npath = {roots}\n"
            ),
        )?;
        Ok(Self(directory))
    }

    fn start(&self, channel: HostStdio) -> std::io::Result<(Child, Input, Messages)> {
        let mut command = Process::new(env!("CARGO_BIN_EXE_agent-runner"));
        command
            .args(["run", "--config"])
            .arg(self.0.join("runner.toml"))
            .current_dir(&self.0)
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let (process, input, output) = channel.start(&mut command)?;
        Ok((process, input, BufReader::new(output).lines()))
    }
}

async fn read_hello(output: &mut Messages) -> std::io::Result<Hello> {
    let line = output.next_line().await?.unwrap();
    let Message::Hello(hello) = codec::decode(line.as_bytes()).unwrap() else {
        panic!("expected hello");
    };
    Ok(hello)
}

fn welcome(hello: &Hello, through: Count) -> Message {
    Message::Welcome(Welcome {
        protocol_version: hello.protocol_version,
        accepted_protocol_versions: vec![hello.protocol_version],
        stream_id: hello.stream_id.clone(),
        confirmed_through: through,
        capabilities: Vec::new(),
        extensions: Vec::new(),
        tools: Vec::new(),
        command_budget: None,
        notice_budget: None,
        stop_cancel: None,
    })
}

async fn exchange_confirmations(channel: HostStdio) -> std::io::Result<()> {
    let directory = TestDirectory::new(&format!("confirm-{channel:?}"))?;
    let (process, mut input, mut output) = directory.start(channel)?;
    let hello = read_hello(&mut output).await?;
    send(&mut input, welcome(&hello, Count::ZERO)).await?;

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
