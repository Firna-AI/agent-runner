//! App notes inside a `message` command: the capability gate and the read filter.

use std::collections::BTreeSet;
use std::sync::Arc;

use runner_protocol::codec::Message;
use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::handshake::{Capability, KnownCapability, PROTOCOL_VERSION};
use runner_protocol::ids::{CommandId, MessageId, NoticeId, ThreadId, TurnId};
use runner_protocol::turns::{MessageCommand, Notice, UserMessage};
use runner_protocol::wire::Count;
use unimock::{MockFn, Unimock, matching};

use crate::connection::Connection;
use crate::store::StoreMock;
use crate::{CommandPreparation, CommandSender, Error, MemoryStore, RunnerStore, WelcomeOptions};

use super::super::{MockTransport, WireMock, hello};

fn note(id: &str) -> Notice {
    Notice {
        id: NoticeId::new(id).unwrap(),
        text: format!("App note {id}"),
    }
}

fn noted_message(notices: Vec<Notice>) -> Command {
    Command::Builtin(BuiltinCommand::Message(MessageCommand {
        command_id: CommandId::new("steer").unwrap(),
        thread_id: ThreadId::new("thread").unwrap(),
        turn_id: TurnId::new("turn").unwrap(),
        message: UserMessage {
            id: MessageId::new("steer").unwrap(),
            text: "Make this bigger".into(),
        },
        attachments: None,
        notices: Some(notices),
    }))
}

fn connection(accept: bool, mock: Arc<Unimock>, store: Arc<dyn RunnerStore>) -> Arc<Connection> {
    let Message::Hello(mut hello) = hello(PROTOCOL_VERSION).decode().unwrap() else {
        panic!("expected hello");
    };
    let capability = Capability::Known(KnownCapability::MessageNotices);
    hello.capabilities.push(capability.clone());
    let options = WelcomeOptions {
        capabilities: if accept { vec![capability] } else { Vec::new() },
        ..Default::default()
    };
    let welcome = options.welcome(&hello, Count::ZERO);
    Arc::new(Connection::new(
        Box::new(MockTransport::new(mock)),
        store,
        Arc::new(hello),
        Arc::new(welcome),
    ))
}

#[tokio::test]
async fn a_message_with_notes_needs_the_accepted_capability() {
    let mock = Arc::new(Unimock::new(()));
    let connection = connection(false, mock, Arc::new(MemoryStore::default()));
    let sender = CommandSender(Arc::downgrade(&connection));
    assert_eq!(
        sender.send(noted_message(vec![note("context")])).await,
        Err(Error::CapabilityNotAccepted)
    );
}

#[tokio::test]
async fn a_message_names_its_notes_to_the_store_and_omits_the_read_ones() {
    let mock = Arc::new(Unimock::new((
        StoreMock::prepare_command
            .next_call(matching!((_, _, target)
            if target.notice_ids.iter().map(NoticeId::as_str).eq(["read", "context"])))
            .returns(Ok(CommandPreparation::Ready {
                read_notice_ids: BTreeSet::from([NoticeId::new("read").unwrap()]),
            })),
        WireMock::send
            .next_call(
                matching!((Message::Command(Command::Builtin(BuiltinCommand::Message(message))),)
            if message.notices.as_ref().is_some_and(|notes| notes.iter().map(|note| note.id.as_str()).eq(["context"]))),
            )
            .returns(Ok(())),
    )));
    let connection = connection(true, mock.clone(), mock);
    let sender = CommandSender(Arc::downgrade(&connection));
    sender
        .send(noted_message(vec![note("read"), note("context")]))
        .await
        .unwrap();
}
