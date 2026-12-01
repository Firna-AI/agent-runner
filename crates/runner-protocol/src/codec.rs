//! Compact JSON framing and decoding for runner protocol messages.

use std::str;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::backend_tools::BackendToolOffer;
use crate::command_budget::CommandBudget;
use crate::commands::{BuiltinCommand, Command};
use crate::envelope::{Confirm, EventEnvelope};
use crate::error::{Error, SizeKind};
use crate::events::BuiltinEventKind;
use crate::extensions::ExtensionType;
use crate::handshake::{Hello, Welcome};
use crate::limits::{check_event_payload, check_size};
use crate::replies::Reply;
use crate::stop::{StopCancel, StopCancelResult};

/// One complete message on the runner connection.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Message {
    /// The runner's handshake offer.
    Hello(Hello),
    /// The backend's handshake acceptance.
    Welcome(Welcome),
    /// The backend's outbox acknowledgment.
    Confirm(Confirm),
    /// Additional command slots from the runner.
    CommandBudget(CommandBudget),
    /// Cancel a turn without new queued work.
    StopCancel(StopCancel),
    /// The result of a connection-local cancellation request.
    StopCancelResult(StopCancelResult),
    /// A numbered runner event.
    Event(EventEnvelope),
    /// A command from the backend.
    Command(Command),
    /// A connection-local reply from the runner.
    Reply(Reply),
}

#[derive(Deserialize)]
struct Tag {
    #[serde(rename = "type")]
    type_name: String,
}

#[derive(Deserialize)]
struct EventBody<'a> {
    #[serde(borrow)]
    event: Option<&'a RawValue>,
}

/// Decode one UTF-8 JSON object. Limits apply to the received bytes.
///
/// The codec preserves an unknown discriminator in a typed error. Other
/// JSON errors carry positions only because parser errors can contain wire values.
pub fn decode(bytes: &[u8]) -> Result<Message, Error> {
    let Tag { type_name } = transport_tag(bytes)?;
    decode_tagged(bytes, &type_name)
}

fn decode_tagged(bytes: &[u8], type_name: &str) -> Result<Message, Error> {
    match type_name {
        "hello" => Ok(Message::Hello(decode_json(bytes)?)),
        "welcome" => {
            let welcome: Welcome<BackendToolOffer> = decode_json(bytes)?;
            Ok(Message::Welcome(welcome.into_accepted().0))
        }
        "confirm" => Ok(Message::Confirm(decode_json(bytes)?)),
        "command.budget" => Ok(Message::CommandBudget(decode_json(bytes)?)),
        "stop.cancel" => {
            check_size(SizeKind::Command, bytes.len())?;
            Ok(Message::StopCancel(decode_json(bytes)?))
        }
        "stop.cancel.result" => Ok(Message::StopCancelResult(decode_json(bytes)?)),
        "event" => decode_event(bytes),
        name if Reply::recognizes(name) => Ok(Message::Reply(decode_json(bytes)?)),
        name if BuiltinCommand::recognizes(name) => {
            check_size(SizeKind::Command, bytes.len())?;
            Ok(Message::Command(Command::Builtin(decode_json(bytes)?)))
        }
        name if ExtensionType::recognizes(name) => {
            check_size(SizeKind::Command, bytes.len())?;
            Ok(Message::Command(Command::Extension(decode_json(bytes)?)))
        }
        _ => Err(Error::UnknownType {
            type_name: type_name.to_owned(),
        }),
    }
}

/// Decode a welcome while retaining markers for invalid tool entries.
///
/// Returns `None` if the message is valid and has another type.
pub fn decode_welcome(bytes: &[u8]) -> Result<Option<Welcome<BackendToolOffer>>, Error> {
    let Tag { type_name } = transport_tag(bytes)?;
    if type_name == "welcome" {
        Ok(Some(decode_json(bytes)?))
    } else {
        decode_tagged(bytes, &type_name).map(|_| None)
    }
}

fn transport_tag(bytes: &[u8]) -> Result<Tag, Error> {
    check_size(SizeKind::Transport, bytes.len())?;
    if let Err(error) = str::from_utf8(bytes) {
        return Err(Error::InvalidUtf8 {
            offset: error.valid_up_to(),
        });
    }
    decode_tag(bytes)
}

fn decode_event(bytes: &[u8]) -> Result<Message, Error> {
    check_size(SizeKind::Event, bytes.len())?;
    let EventBody { event } = decode_json(bytes)?;
    let event = event.ok_or(Error::MissingEvent)?;
    let Tag { type_name } = decode_tag(event.get().as_bytes())?;
    if BuiltinEventKind::from_tag(&type_name).is_none() && !ExtensionType::recognizes(&type_name) {
        return Err(Error::UnknownType { type_name });
    }
    let envelope: EventEnvelope = decode_json(bytes)?;
    check_event_payload(&envelope.event, Some(event.get().len()))?;
    Ok(Message::Event(envelope))
}

fn decode_tag(bytes: &[u8]) -> Result<Tag, Error> {
    let first = bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace());
    if first != Some(b'{') {
        return Err(Error::ExpectedObject);
    }
    decode_json(bytes)
}

/// Encode one compact UTF-8 JSON object without a trailing line delimiter.
pub fn encode(message: &Message) -> Result<Vec<u8>, Error> {
    let bytes = encode_json(message)?;
    match message {
        Message::Command(_) | Message::StopCancel(_) => check_size(SizeKind::Command, bytes.len())?,
        Message::Event(envelope) => {
            check_size(SizeKind::Event, bytes.len())?;
            check_event_payload(&envelope.event, None)?;
        }
        _ => check_size(SizeKind::Transport, bytes.len())?,
    }
    Ok(bytes)
}

fn decode_json<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, Error> {
    match serde_json::from_slice(bytes) {
        Ok(value) => Ok(value),
        Err(error) => Err(Error::InvalidJson {
            line: error.line(),
            column: error.column(),
        }),
    }
}

fn encode_json(value: &impl Serialize) -> Result<Vec<u8>, Error> {
    match serde_json::to_vec(value) {
        Ok(bytes) => Ok(bytes),
        Err(_) => Err(Error::Encode),
    }
}

/// Count the bytes in the compact JSON encoding of a protocol value.
pub fn encoded_size(value: &impl Serialize) -> Result<usize, Error> {
    Ok(encode_json(value)?.len())
}
