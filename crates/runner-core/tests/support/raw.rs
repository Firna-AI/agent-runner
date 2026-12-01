//! Sending ordered frames to the runner without the receiver.

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::handshake::{Hello, Welcome};
use runner_core::protocol::ids::CommandId;
use runner_core::protocol::wire::Count;
use runner_core::transport::Transport;
use tokio::io::{AsyncWriteExt, DuplexStream, WriteHalf};

use super::{Host, bounded};

pub(crate) fn welcome(hello: &Hello, through: u64) -> Message {
    Message::Welcome(Welcome {
        protocol_version: hello.protocol_version,
        accepted_protocol_versions: vec![hello.protocol_version],
        stream_id: hello.stream_id.clone(),
        confirmed_through: Count::new(through).unwrap(),
        capabilities: hello.capabilities.clone(),
        extensions: Vec::new(),
        tools: Vec::new(),
        command_budget: None,
        notice_budget: None,
        stop_cancel: hello.stop_cancel,
    })
}

pub(crate) async fn begin_stdio(host: &Host) -> (Box<dyn Transport>, WriteHalf<DuplexStream>) {
    begin_stdio_with(host, |hello| welcome(hello, 0)).await
}

pub(crate) async fn begin_stdio_with(
    host: &Host,
    accept: impl FnOnce(&Hello) -> Message,
) -> (Box<dyn Transport>, WriteHalf<DuplexStream>) {
    let (reader, mut writer) = host.stdio_pipe();
    let Some(Message::Hello(hello)) = read(&*reader).await else {
        panic!("expected hello");
    };
    send_wire(&mut writer, accept(&hello)).await;
    for _ in 0..3 {
        builtin(&*reader).await;
    }
    (reader, writer)
}

pub(crate) async fn builtin(transport: &dyn Transport) -> BuiltinEvent {
    let Some(Message::Event(event)) = read(transport).await else {
        panic!("expected a numbered event");
    };
    let Event::Builtin(event) = event.event else {
        panic!("expected a builtin event");
    };
    event
}

pub(crate) fn stats(command_id: &str) -> BuiltinCommand {
    BuiltinCommand::StatsRead(CommandIdentity {
        command_id: CommandId::new(command_id).unwrap(),
    })
}

pub(crate) async fn send_wire(writer: &mut WriteHalf<DuplexStream>, message: Message) {
    send_line(writer, &codec::encode(&message).unwrap()).await;
}

pub(crate) async fn send_raw(writer: &mut WriteHalf<DuplexStream>, command: BuiltinCommand) {
    send_wire(writer, Message::Command(Command::Builtin(command))).await;
}

pub(crate) async fn send_line(writer: &mut WriteHalf<DuplexStream>, bytes: &[u8]) {
    bounded(async {
        writer.write_all(bytes).await.unwrap();
        writer.write_all(b"\n").await.unwrap();
    })
    .await;
}

pub(crate) async fn read(transport: &dyn Transport) -> Option<Message> {
    bounded(transport.receive())
        .await
        .unwrap()
        .map(|frame| frame.decode().unwrap())
}
