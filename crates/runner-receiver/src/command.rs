//! Send typed backend commands on an accepted connection.

use std::sync::Weak;

use runner_protocol::codec::{self, Message};
use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::files::reports::RefreshReport;
use runner_protocol::handshake::{Capability, KnownCapability};
use runner_protocol::ids::{ThreadId, TurnId};

use crate::connection::Connection;
use crate::error::Error;
use crate::store::{CommandPreparation, ThreadCommand};

/// A cloneable handle for sending commands while its receiver is connected.
#[derive(Clone)]
pub struct CommandSender(pub(crate) Weak<Connection>);

impl CommandSender {
    /// Send and flush one typed command. `turn` and `stop` record the target
    /// identity first, so a runner reply can be recognized as soon as it arrives.
    /// Both commands return `Error::TurnEnded` after the end is stored.
    pub async fn send(&self, command: Command) -> Result<(), Error> {
        let connection = self.0.upgrade().ok_or(Error::Closed)?;
        connection.while_open(send(&connection, command)).await?
    }
}

async fn send(connection: &Connection, command: Command) -> Result<(), Error> {
    let stop = matches!(&command, Command::Builtin(BuiltinCommand::Stop(_)));
    let carries_notes = match &command {
        Command::Builtin(BuiltinCommand::Turn(turn)) => {
            turn.notices.as_ref().is_some_and(|notes| !notes.is_empty())
        }
        Command::Builtin(BuiltinCommand::Notice(notice)) => !notice.notices.is_empty(),
        _ => false,
    };
    let target = match &command {
        Command::Builtin(command) => {
            if let Some(capability) = required_capability(command)
                && !connection
                    .welcome
                    .capabilities
                    .contains(&Capability::Known(capability))
            {
                return Err(Error::CapabilityNotAccepted);
            }
            thread_target(command)
        }
        Command::Extension(command) => {
            if !connection
                .welcome
                .extensions
                .iter()
                .any(|extension| extension.as_str() == command.message_type.extension_name())
            {
                return Err(Error::ExtensionNotActive);
            }
            None
        }
    };
    let message = Message::Command(command);
    let Some(target) = target else {
        return connection.send(&message).await;
    };
    let locks = connection.thread_commands(&target.thread_id).await;
    let _order = if stop {
        None
    } else {
        Some(locks.order.lock().await)
    };
    if target.register_turn.is_some()
        && let Err(source) = codec::encode(&message)
    {
        return Err(Error::CommandEncoding(source));
    }
    let permit = if stop {
        None
    } else {
        connection.reserve_command().await?
    };
    let _notes = if carries_notes {
        Some(locks.notes.read().await)
    } else {
        None
    };
    let _ends = if target.register_turn.is_some() {
        Some(locks.ends.read().await)
    } else {
        None
    };
    let _resend = if carries_notes || target.register_turn.is_some() {
        Some(connection.track_resend().await)
    } else {
        None
    };
    match connection
        .store
        .prepare_command(
            &connection.hello.runner_id,
            &connection.hello.stream_id,
            &target,
        )
        .await
    {
        Ok(CommandPreparation::Ready) => {}
        Ok(CommandPreparation::ReadOnlyThread) => return Err(Error::ReadOnlyThread),
        Ok(CommandPreparation::TurnEnded) => return Err(Error::TurnEnded),
        Err(source) => {
            connection.close();
            return Err(Error::Store(source));
        }
    }
    connection.send_reserved(&message, permit).await
}

fn thread_target(command: &BuiltinCommand) -> Option<ThreadCommand> {
    let (thread, turn): (&ThreadId, Option<&TurnId>) = match command {
        BuiltinCommand::Turn(command) => (&command.thread_id, Some(&command.turn_id)),
        BuiltinCommand::Stop(command) => (&command.thread_id, Some(&command.turn_id)),
        BuiltinCommand::Message(command) => (&command.thread_id, None),
        BuiltinCommand::Interrupt(command) => (&command.thread_id, None),
        BuiltinCommand::Settings(command) => (&command.thread_id, None),
        BuiltinCommand::Notice(command) => (&command.thread_id, None),
        BuiltinCommand::AttachmentPut(command) => (&command.thread_id, None),
        _ => return None,
    };
    Some(ThreadCommand {
        thread_id: thread.clone(),
        register_turn: turn.cloned(),
    })
}

fn required_capability(command: &BuiltinCommand) -> Option<KnownCapability> {
    match command {
        BuiltinCommand::AttachmentPut(_) => Some(KnownCapability::Attachments),
        BuiltinCommand::SkillRead(_) => Some(KnownCapability::Skills),
        BuiltinCommand::UpdateCheck(_) => Some(KnownCapability::Update),
        BuiltinCommand::ReportRefresh(command) => match command.report {
            RefreshReport::Ports => Some(KnownCapability::Ports),
            RefreshReport::Skills => Some(KnownCapability::Skills),
            _ => None,
        },
        _ => None,
    }
}
