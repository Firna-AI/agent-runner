//! Send typed backend commands on an accepted connection.

use std::collections::BTreeSet;
use std::sync::Weak;

use runner_protocol::codec::{self, Message};
use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::files::reports::RefreshReport;
use runner_protocol::handshake::{Capability, KnownCapability};
use runner_protocol::ids::{NoticeId, ThreadId, TurnId};

use crate::connection::Connection;
use crate::error::Error;

/// The information needed to prepare a thread command for sending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadCommand {
    /// The target thread.
    pub thread_id: ThreadId,
    /// The turn identity to register for a `turn` or `stop` command.
    pub register_turn: Option<TurnId>,
    /// The notes in this command, in send order.
    pub notice_ids: Vec<NoticeId>,
}

/// The result of checking a thread command against stored state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandPreparation {
    /// The command passed the thread and turn checks.
    Ready {
        /// IDs from this command that already have a committed read receipt.
        read_notice_ids: BTreeSet<NoticeId>,
    },
    /// The thread belongs to a subagent.
    ReadOnlyThread,
    /// The target of `turn` or `stop` already has a stored end.
    TurnEnded,
}

/// A cloneable handle for sending commands while its receiver is connected.
#[derive(Clone)]
pub struct CommandSender(pub(crate) Weak<Connection>);

impl CommandSender {
    /// Send and flush one typed command. `turn` and `stop` record the target
    /// identity first, so a runner reply can be recognized as soon as it arrives.
    /// Both commands return `Error::TurnEnded` after the end is stored.
    /// Omit notes with stored receipts and skip sending an empty `notice`.
    pub async fn send(&self, command: Command) -> Result<(), Error> {
        let connection = self.0.upgrade().ok_or(Error::Closed)?;
        connection.while_open(send(&connection, command)).await?
    }
}

async fn send(connection: &Connection, command: Command) -> Result<(), Error> {
    let stop = matches!(&command, Command::Builtin(BuiltinCommand::Stop(_)));
    let class = command.budget_class();
    let separate_notice =
        command.uses_notice_budget() && connection.welcome.notice_budget.is_some();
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
    let mut message = Message::Command(command);
    let Some(target) = target else {
        return connection.send(&message).await;
    };
    let carries_notes = !target.notice_ids.is_empty();
    let locks = connection.thread_commands(&target.thread_id).await;
    let _notice_order = if separate_notice {
        Some(locks.notice_order.lock().await)
    } else {
        None
    };
    let notice_permit = if separate_notice {
        connection.reserve(class).await?
    } else {
        None
    };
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
    let permit = if separate_notice {
        notice_permit
    } else {
        connection.reserve(class).await?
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
    let read_notice_ids = match connection
        .store
        .prepare_command(
            &connection.hello.runner_id,
            &connection.hello.stream_id,
            &target,
        )
        .await
    {
        Ok(CommandPreparation::Ready { read_notice_ids }) => read_notice_ids,
        Ok(CommandPreparation::ReadOnlyThread) => return Err(Error::ReadOnlyThread),
        Ok(CommandPreparation::TurnEnded) => return Err(Error::TurnEnded),
        Err(source) => {
            connection.close();
            return Err(Error::Store(source));
        }
    };
    match &mut message {
        Message::Command(Command::Builtin(BuiltinCommand::Turn(turn))) => {
            if let Some(notices) = &mut turn.notices {
                notices.retain(|note| !read_notice_ids.contains(&note.id));
            }
        }
        Message::Command(Command::Builtin(BuiltinCommand::Notice(notice))) => {
            notice
                .notices
                .retain(|note| !read_notice_ids.contains(&note.id));
            if notice.notices.is_empty() {
                return Ok(());
            }
        }
        _ => {}
    }
    connection.send_reserved(&message, permit).await
}

fn thread_target(command: &BuiltinCommand) -> Option<ThreadCommand> {
    let (thread, turn, notes) = match command {
        BuiltinCommand::Turn(command) => (
            &command.thread_id,
            Some(&command.turn_id),
            command.notices.as_deref().unwrap_or_default(),
        ),
        BuiltinCommand::Stop(command) => (&command.thread_id, Some(&command.turn_id), &[][..]),
        BuiltinCommand::Message(command) => (&command.thread_id, None, &[][..]),
        BuiltinCommand::Interrupt(command) => (&command.thread_id, None, &[][..]),
        BuiltinCommand::Settings(command) => (&command.thread_id, None, &[][..]),
        BuiltinCommand::Notice(command) => (&command.thread_id, None, command.notices.as_slice()),
        BuiltinCommand::AttachmentPut(command) => (&command.thread_id, None, &[][..]),
        _ => return None,
    };
    Some(ThreadCommand {
        thread_id: thread.clone(),
        register_turn: turn.cloned(),
        notice_ids: notes.iter().map(|note| note.id.clone()).collect(),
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
