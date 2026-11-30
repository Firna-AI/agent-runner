//! Typed command identity and minimal recovery for an unreadable turn.

use std::borrow::Cow;

use runner_protocol::codec::Message;
use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::ids::{CommandId, ThreadId, TurnId};
use runner_protocol::json::repair_lone_surrogates;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turn_events::TurnContext;
use runner_transport::Frame;
use serde::Deserialize;
use serde_json::value::RawValue;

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

impl IncomingCommand {
    pub(super) fn uses_command_budget(&self) -> bool {
        match self {
            Self::Valid(command) => command.uses_command_budget(),
            Self::MalformedTurn(_) | Self::Invalid => true,
        }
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
    let credential = hints.credential.map(RawValue::get);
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
    }
}
