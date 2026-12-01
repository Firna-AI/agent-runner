//! Decode runner messages and recover numbered identities for refusals.

use runner_protocol::codec::Message;
use runner_protocol::command_budget::CommandBudget;
use runner_protocol::envelope::EventEnvelope;
use runner_protocol::error::{self, SizeKind};
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::files::reports::RefreshReport;
use runner_protocol::handshake::{Capability, KnownCapability, Welcome};
use runner_protocol::ids::{StreamId, ThreadId};
use runner_protocol::limits::{
    MAX_OPTIONAL_REPORT_BYTES, MAX_PORTS, MAX_SKILL_DESCRIPTION_CHARS, MAX_SKILLS_PER_AGENT,
    MAX_TURN_CHANGED_FILES, MAX_TURN_FILES_BYTES,
};
use runner_protocol::optional_reports::Skill;
use runner_protocol::refusals::RefusalReason;
use runner_protocol::replies::Reply;
use runner_protocol::stop::StopCancelResult;
use runner_protocol::wire::{Count, PositiveCount};
use runner_transport::Frame;
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::error::Error;
use crate::event_hints::{EventHints, read_object};

/// An incoming numbered event, decoded or reduced to the metadata for a refusal.
pub struct IncomingEvent {
    pub(crate) stream_id: StreamId,
    pub(crate) event_number: PositiveCount,
    pub(crate) payload: Payload,
}

pub(crate) enum Answer {
    End,
    Notice,
}

impl IncomingEvent {
    /// Borrow the event's stream for storage routing.
    pub fn stream_id(&self) -> &StreamId {
        &self.stream_id
    }

    /// Read the event's one-based position.
    pub fn event_number(&self) -> PositiveCount {
        self.event_number
    }

    pub(crate) fn answer(&self) -> Option<(&ThreadId, Answer)> {
        match &self.payload {
            Payload::Event(envelope) => match &envelope.event {
                Event::Builtin(BuiltinEvent::TurnCompleted(end)) => {
                    Some((&end.turn.thread_id, Answer::End))
                }
                Event::Builtin(BuiltinEvent::TurnFailed(end)) => {
                    Some((&end.turn.thread_id, Answer::End))
                }
                Event::Builtin(BuiltinEvent::NoticeRead(read)) => {
                    Some((&read.turn.thread_id, Answer::Notice))
                }
                _ => None,
            },
            Payload::Refused(hints, _) => hints
                .ended_turn
                .as_ref()
                .map(|turn| (&turn.thread_id, Answer::End))
                .or_else(|| {
                    hints
                        .note_thread
                        .as_ref()
                        .map(|thread| (thread, Answer::Notice))
                }),
        }
    }

    fn refused(frame: &Frame, reason: RefusalReason) -> Result<Self, Error> {
        let WireEvent {
            envelope_type: WireEventType::Event,
            stream_id,
            event_number,
            event,
        } = read_object(frame.as_bytes()).ok_or(Error::UnreadableEvent)?;
        Ok(Self {
            stream_id,
            event_number,
            payload: Payload::Refused(EventHints::from_wire(event), reason),
        })
    }
}

pub(crate) enum Payload {
    Event(Box<EventEnvelope>),
    Refused(EventHints, RefusalReason),
}

pub(crate) enum Incoming {
    Event(IncomingEvent),
    Reply(Reply),
    CommandBudget(CommandBudget),
    StopCancelResult(StopCancelResult),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireEvent<'a> {
    #[serde(rename = "type")]
    envelope_type: WireEventType,
    stream_id: StreamId,
    event_number: PositiveCount,
    #[serde(borrow)]
    event: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct WireType {
    #[serde(rename = "type")]
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum WireEventType {
    Event,
}

#[derive(Deserialize)]
struct TurnFiles<'a> {
    #[serde(borrow)]
    files: &'a RawValue,
}

impl Incoming {
    pub(crate) fn decode(frame: &Frame, welcome: &Welcome) -> Result<Self, Error> {
        let mut event = match frame.decode() {
            Ok(Message::Event(envelope)) => IncomingEvent {
                stream_id: envelope.header.stream_id.clone(),
                event_number: envelope.header.event_number,
                payload: if valid_event(&envelope.event, welcome, frame.as_bytes()) {
                    Payload::Event(Box::new(envelope))
                } else {
                    Payload::Refused(
                        EventHints::from_event(&envelope.event),
                        RefusalReason::Invalid,
                    )
                },
            },
            Ok(Message::Reply(reply)) => return Ok(Self::Reply(reply)),
            Ok(Message::CommandBudget(grant)) => return Ok(Self::CommandBudget(grant)),
            Ok(Message::StopCancelResult(result)) => return Ok(Self::StopCancelResult(result)),
            Ok(_) => return Err(Error::UnexpectedMessage),
            Err(runner_transport::error::Error::Protocol { source }) => {
                if read_object::<WireType>(frame.as_bytes())
                    .is_some_and(|wire| wire.name == "command.budget")
                {
                    return Err(Error::InvalidCommandBudget);
                }
                let reason = match source {
                    error::Error::TooLarge {
                        kind: SizeKind::Event,
                        ..
                    } => RefusalReason::TooLarge,
                    _ => RefusalReason::Invalid,
                };
                IncomingEvent::refused(frame, reason)?
            }
            Err(source) => return Err(Error::Transport(source)),
        };
        if event.stream_id != welcome.stream_id {
            return Err(Error::WrongStream);
        }
        if let Payload::Refused(hints, _) = &mut event.payload
            && hints
                .report
                .as_ref()
                .is_some_and(|report| !report_enabled(&report.target, welcome))
        {
            hints.report = None;
        }
        Ok(Self::Event(event))
    }
}

fn valid_event(event: &Event, welcome: &Welcome, bytes: &[u8]) -> bool {
    match event {
        Event::Extension(event) => welcome
            .extensions
            .iter()
            .any(|name| name.as_str() == event.message_type.extension_name()),
        Event::Builtin(BuiltinEvent::PortsUpdated(ports)) => {
            report_enabled(&RefreshReport::Ports, welcome)
                && ports.ports.len() <= MAX_PORTS
                && report_fits(bytes)
        }
        Event::Builtin(BuiltinEvent::SkillsUpdated(skills)) => {
            report_enabled(&RefreshReport::Skills, welcome)
                && valid_skills(&skills.claude)
                && valid_skills(&skills.codex)
                && report_fits(bytes)
        }
        Event::Builtin(BuiltinEvent::TurnCompleted(end)) => {
            end.files.len() <= MAX_TURN_CHANGED_FILES
                && (end.files_unavailable.is_none()
                    || (end.files.is_empty() && end.omitted_file_count == Count::ZERO))
                && raw_event(bytes)
                    .and_then(|raw| read_object::<TurnFiles<'_>>(raw.get().as_bytes()))
                    .is_some_and(|files| files.files.get().len() <= MAX_TURN_FILES_BYTES)
        }
        _ => true,
    }
}

pub(crate) fn report_enabled(report: &RefreshReport, welcome: &Welcome) -> bool {
    let capability = match report {
        RefreshReport::Ports => KnownCapability::Ports,
        RefreshReport::Skills => KnownCapability::Skills,
        RefreshReport::Tree { .. } | RefreshReport::Changes { .. } => return true,
    };
    welcome
        .capabilities
        .contains(&Capability::Known(capability))
}

fn valid_skills(skills: &[Skill]) -> bool {
    skills.len() <= MAX_SKILLS_PER_AGENT
        && skills
            .iter()
            .all(|skill| skill.description.chars().count() <= MAX_SKILL_DESCRIPTION_CHARS)
}

fn raw_event(bytes: &[u8]) -> Option<&RawValue> {
    read_object::<WireEvent<'_>>(bytes)?.event
}

fn report_fits(bytes: &[u8]) -> bool {
    raw_event(bytes).is_some_and(|event| event.get().len() <= MAX_OPTIONAL_REPORT_BYTES)
}
