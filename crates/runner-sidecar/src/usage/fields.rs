//! Selected fields from a model answer or event.

use runner_protocol::turns::Agent;

use super::TokenUsage;
use super::wire;

/// The event types that can affect usage or completeness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    /// The start of a messages stream.
    MessageStart,
    /// Cumulative counts from the messages stream.
    MessageDelta,
    /// The end of a messages stream.
    MessageStop,
    /// An error reported in a messages stream.
    Error,
    /// Creation or progress of a response.
    ResponseModel,
    /// A completed, incomplete, or failed response.
    ResponseTerminal,
}

/// The model and token counts found at one object path.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Payload {
    /// The model name.
    pub(super) model: Option<String>,
    /// The counts, if a usage object parsed.
    pub(super) usage: Option<TokenUsage>,
    /// Whether a usage value at this path failed to parse.
    pub(super) bad_usage: bool,
}

/// The selected fields and syntax result for one JSON value.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Value {
    /// Whether the input contained exactly one complete JSON value.
    pub(super) valid: bool,
    /// The event type, when recognized.
    pub(super) event: Option<Event>,
    /// Fields in the root object.
    pub(super) root: Payload,
    /// Fields in the top-level message object.
    pub(super) message: Payload,
    /// Fields in the top-level response object.
    pub(super) response: Payload,
    /// Usage from all selected paths, merged in the order it was read.
    pub(super) usage: Option<TokenUsage>,
    /// Whether the value exceeded a capture or nesting limit.
    pub(super) over_limit: bool,
}

/// The object paths with fields needed for usage.
#[derive(Clone, Copy)]
pub(super) enum Scope {
    /// The root object.
    Root,
    /// The top-level message.
    Message,
    /// The top-level response.
    Response,
}

/// The path of the next value in the JSON reader.
#[derive(Clone, Copy)]
pub(super) enum Path {
    /// An object with fields of interest.
    Object(Scope),
    /// The root event type.
    Event,
    /// The model within a selected object.
    Model(Scope),
    /// The usage within a selected object.
    Usage(Scope),
    /// A value to scan for syntax only.
    Skip,
}

impl Scope {
    /// Select a path from a key in this object.
    pub(super) fn key(self, raw: &[u8]) -> Path {
        let key = serde_json::from_slice::<String>(raw);
        match (self, key.as_deref()) {
            (Self::Root, Ok("type")) => Path::Event,
            (Self::Root, Ok("message")) => Path::Object(Self::Message),
            (Self::Root, Ok("response")) => Path::Object(Self::Response),
            (_, Ok("model")) => Path::Model(self),
            (_, Ok("usage")) => Path::Usage(self),
            _ => Path::Skip,
        }
    }
}

impl Value {
    /// Decode a complete captured value and retain its selected fields.
    pub(super) fn capture(&mut self, path: Path, bytes: &[u8], agent: Agent) {
        match path {
            Path::Event => {
                let event = serde_json::from_slice::<String>(bytes);
                self.event = match event.as_deref() {
                    Ok("message_start") => Some(Event::MessageStart),
                    Ok("message_delta") => Some(Event::MessageDelta),
                    Ok("message_stop") => Some(Event::MessageStop),
                    Ok("error") => Some(Event::Error),
                    Ok("response.created" | "response.in_progress") => Some(Event::ResponseModel),
                    Ok("response.completed" | "response.incomplete" | "response.failed") => {
                        Some(Event::ResponseTerminal)
                    }
                    _ => None,
                };
            }
            Path::Model(scope) => {
                if let Ok(model) = serde_json::from_slice(bytes) {
                    self.payload(scope).model = Some(model);
                }
            }
            Path::Usage(scope) => {
                let payload = self.payload(scope);
                if let Some((counts, malformed)) = wire::counts(bytes, agent) {
                    payload.usage.get_or_insert_default().update(counts);
                    payload.bad_usage |= malformed;
                    self.usage.get_or_insert_default().update(counts);
                } else {
                    payload.bad_usage = true;
                }
            }
            Path::Skip | Path::Object(_) => {}
        }
    }

    /// Mark a usage field whose value has the wrong shape.
    pub(super) fn bad_usage(&mut self, scope: Scope) {
        self.payload(scope).bad_usage = true;
    }

    fn payload(&mut self, scope: Scope) -> &mut Payload {
        match scope {
            Scope::Root => &mut self.root,
            Scope::Message => &mut self.message,
            Scope::Response => &mut self.response,
        }
    }
}
