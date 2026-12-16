//! Typed command identity and minimal recovery for an unreadable turn.

use std::borrow::Cow;
use std::sync::Arc;

use runner_protocol::codec::Message;
use runner_protocol::command_budget::CommandClass;
use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::credentials::TurnLoginKind;
use runner_protocol::ids::{CommandId, ThreadId, TurnId};
use runner_protocol::json::repair_lone_surrogates;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::stop::StopCancelResult;
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::TurnControl;
use runner_transport::Frame;
use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::sync::watch;

use crate::error::Error;
use crate::runtime::Shared;
use crate::state::GuardKey;

use super::command_budget::CommandPermit;
use super::{Inbound, Link, Negotiated};

pub(crate) enum IncomingCommand {
    Valid(Box<Command>),
    MalformedTurn(MalformedTurn),
    Invalid,
}

pub(crate) struct MalformedTurn {
    pub(crate) turn: TurnContext,
    pub(crate) command_id: Option<CommandId>,
    pub(crate) token: Option<SensitiveString>,
    pub(crate) gateway_url: Option<String>,
}

pub(crate) struct QueuedCommand {
    pub(crate) input: IncomingCommand,
    pub(crate) guards: Vec<Arc<()>>,
    pub(crate) permit: CommandPermit,
    pub(crate) pending_stop: Option<watch::Receiver<bool>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hints<'a> {
    #[serde(rename = "type")]
    kind: String,
    thread_id: ThreadId,
    turn_id: TurnId,
    #[serde(borrow)]
    command_id: Option<&'a RawValue>,
    #[serde(borrow)]
    credential: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Credential {
    token: SensitiveString,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GatewayHint {
    gateway_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginHint {
    login_kind: TurnLoginKind,
}

impl IncomingCommand {
    fn budget_class(&self) -> Option<CommandClass> {
        match self {
            Self::Valid(command) => command.budget_class(),
            Self::MalformedTurn(_) | Self::Invalid => Some(CommandClass::Ordinary),
        }
    }

    pub(crate) fn stop(&self) -> Option<&TurnControl> {
        if let Self::Valid(command) = self
            && let Command::Builtin(BuiltinCommand::Stop(stop)) = &**command
        {
            return Some(stop);
        }
        None
    }

    pub(crate) fn from_frame(
        frame: &Frame,
        message: Result<Message, runner_transport::error::Error>,
    ) -> Self {
        match message {
            Ok(Message::Command(command)) => Self::Valid(Box::new(command)),
            Err(_) => malformed(frame).map_or(Self::Invalid, Self::MalformedTurn),
            Ok(_) => Self::Invalid,
        }
    }

    fn enqueue(
        self,
        shared: &Shared,
        negotiated: &Arc<Negotiated>,
        permit: CommandPermit,
    ) -> Result<Inbound, Error> {
        let mut keys = Vec::new();
        let mut pending_turn = None;
        match &self {
            Self::Valid(command) => {
                match &**command {
                    Command::Builtin(BuiltinCommand::Turn(turn)) => {
                        pending_turn = Some(turn.as_ref());
                        keys.push(GuardKey::Turn(turn.thread_id.clone(), turn.turn_id.clone()));
                        keys.extend(
                            turn.notices.iter().flatten().map(|note| {
                                GuardKey::Notice(turn.thread_id.clone(), note.id.clone())
                            }),
                        );
                    }
                    Command::Builtin(BuiltinCommand::Stop(stop)) => {
                        keys.push(GuardKey::Turn(stop.thread_id.clone(), stop.turn_id.clone()));
                    }
                    Command::Builtin(BuiltinCommand::Notice(command)) => {
                        keys.extend(command.notices.iter().map(|note| {
                            GuardKey::Notice(command.thread_id.clone(), note.id.clone())
                        }));
                    }
                    _ => {}
                }
            }
            Self::MalformedTurn(command) => keys.push(GuardKey::Turn(
                command.turn.thread_id.clone(),
                command.turn.turn_id.clone(),
            )),
            Self::Invalid => {}
        }
        let guards = shared.journal.pin_guards(keys)?;
        let pending_stop = if let Some(turn) = pending_turn {
            let turn_pin = guards.first().cloned().ok_or(Error::Task)?;
            Some(
                shared
                    .commands
                    .track_pending(turn, negotiated.offers.clone(), turn_pin)?,
            )
        } else {
            None
        };
        Ok(Inbound::Command(
            QueuedCommand {
                input: self,
                guards,
                permit,
                pending_stop,
            },
            negotiated.clone(),
        ))
    }
}

impl Link {
    pub(super) fn receive_command(
        &self,
        negotiated: &Arc<Negotiated>,
        frame: &Frame,
        message: Result<Message, runner_transport::error::Error>,
    ) -> Result<(), Error> {
        if let Ok(Message::StopCancel(cancel)) = &message
            && negotiated.stop_cancel
        {
            let known = self.shared.commands.stop(&cancel.stop)?;
            let result = StopCancelResult {
                request: cancel.request,
                known,
            };
            return negotiated
                .stop_results
                .try_send(result)
                .or(Err(Error::StopResults));
        }

        let command = IncomingCommand::from_frame(frame, message);
        let stop = command.stop();
        let charged_stop = negotiated.renews_commands && negotiated.stop_cancel;
        let class = command.budget_class();
        let credit = if stop.is_none() || charged_stop {
            class.and_then(|class| negotiated.credit(class))
        } else {
            None
        };
        let permit = credit
            .map(|_| self.command_budget.admit(class, credit))
            .transpose()?;
        if let Some(stop) = stop
            && self.shared.commands.stop(stop)?
        {
            return Ok(());
        }
        if let Some(permit) = self.shared.should_queue(&command, || match permit {
            Some(permit) => Ok(permit),
            None => self.command_budget.admit(class, None),
        })? {
            let inbound = command.enqueue(&self.shared, negotiated, permit)?;
            let _ = self.engine.send(inbound);
        }
        Ok(())
    }
}

pub(super) fn repair_frame(frame: Frame) -> Result<Frame, runner_transport::error::Error> {
    match repair_lone_surrogates(frame.as_bytes()) {
        Cow::Borrowed(_) => Ok(frame),
        Cow::Owned(bytes) => Frame::new(bytes),
    }
}

fn malformed(frame: &Frame) -> Option<MalformedTurn> {
    let bytes = frame.as_bytes();
    if bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        != Some(b'{')
    {
        return None;
    }
    let hints: Hints<'_> = serde_json::from_slice(bytes).ok()?;
    if hints.kind != "turn" {
        return None;
    }
    let credential = hints.credential.map(RawValue::get).filter(|raw| {
        !serde_json::from_str::<LoginHint>(raw)
            .is_ok_and(|hint| hint.login_kind == TurnLoginKind::Machine)
    });
    Some(MalformedTurn {
        turn: TurnContext {
            thread_id: hints.thread_id,
            turn_id: hints.turn_id,
        },
        command_id: hints
            .command_id
            .and_then(|raw| serde_json::from_str(raw.get()).ok()),
        gateway_url: credential
            .and_then(|raw| serde_json::from_str::<GatewayHint>(raw).ok())
            .map(|hint| hint.gateway_url),
        token: credential
            .and_then(|raw| serde_json::from_str::<Credential>(raw).ok())
            .map(|value| value.token),
    })
}

pub(crate) fn command_id(command: &Command) -> &CommandId {
    let command = match command {
        Command::Builtin(command) => command,
        Command::Extension(extension) => return &extension.command_id,
    };
    match command {
        BuiltinCommand::Turn(command) => &command.command_id,
        BuiltinCommand::Message(command) => &command.command_id,
        BuiltinCommand::Interrupt(command) | BuiltinCommand::Stop(command) => &command.command_id,
        BuiltinCommand::Settings(command) => &command.command_id,
        BuiltinCommand::Notice(command) => &command.command_id,
        BuiltinCommand::AttachmentPut(command) => &command.command_id,
        BuiltinCommand::FileRead(command) => &command.command_id,
        BuiltinCommand::FileDiff(command) => &command.command_id,
        BuiltinCommand::ReportRefresh(command) => &command.command_id,
        BuiltinCommand::StatsRead(command) | BuiltinCommand::UpdateCheck(command) => {
            &command.command_id
        }
        BuiltinCommand::SecretGrant(command) => &command.command_id,
        BuiltinCommand::SecretDeny(command) => &command.command_id,
        BuiltinCommand::ToolResult(command) => &command.command_id,
        BuiltinCommand::SkillRead(command) => &command.command_id,
        BuiltinCommand::LoginCheck(command) => &command.command_id,
    }
}
