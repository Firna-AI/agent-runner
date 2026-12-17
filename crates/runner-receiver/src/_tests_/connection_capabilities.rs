//! Commands blocked by a capability the welcome did not accept.

use std::sync::Arc;

use runner_protocol::codec::Message;
use runner_protocol::commands::{BuiltinCommand, Command, CommandIdentity};
use runner_protocol::files::reports::{RefreshReport, ReportRefresh};
use runner_protocol::handshake::{Capability, KnownCapability, PROTOCOL_VERSION};
use runner_protocol::ids::CommandId;
use runner_protocol::machine_login::LoginCheck;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Count;
use unimock::{MockFn, Unimock, matching};

use crate::connection::Connection;
use crate::{CommandSender, Error, MemoryStore, WelcomeOptions};

use super::{MockTransport, WireMock, hello};

#[tokio::test]
async fn offered_commands_are_blocked_when_welcome_declines_capabilities() {
    let Message::Hello(mut hello) = hello(PROTOCOL_VERSION).decode().unwrap() else {
        panic!("expected hello");
    };
    hello.capabilities.extend([
        Capability::Known(KnownCapability::Ports),
        Capability::Known(KnownCapability::MachineLogin),
    ]);
    let welcome = WelcomeOptions::default().welcome(&hello, Count::ZERO);
    let wire = Arc::new(Unimock::new(
        WireMock::send
            .each_call(matching!(_))
            .answers(&|_, _| Ok(()))
            .once(),
    ));
    let connection = Arc::new(Connection::new(
        Box::new(MockTransport::new(wire)),
        Arc::new(MemoryStore::default()),
        Arc::new(hello),
        Arc::new(welcome),
    ));
    let sender = CommandSender(Arc::downgrade(&connection));
    let command = Command::Builtin(BuiltinCommand::ReportRefresh(ReportRefresh {
        command_id: CommandId::new("ports").unwrap(),
        report: RefreshReport::Ports,
    }));
    assert_eq!(
        sender.send(command).await,
        Err(Error::CapabilityNotAccepted)
    );
    let command = Command::Builtin(BuiltinCommand::LoginCheck(LoginCheck {
        command_id: CommandId::new("login").unwrap(),
        agent: Agent::Claude,
    }));
    assert_eq!(
        sender.send(command).await,
        Err(Error::CapabilityNotAccepted)
    );
    assert_eq!(
        sender
            .send(Command::Builtin(BuiltinCommand::StatsRead(
                CommandIdentity {
                    command_id: CommandId::new("stats").unwrap(),
                }
            )))
            .await,
        Ok(())
    );
}
