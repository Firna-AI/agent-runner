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
    /// An output item finished streaming.
    ResponseItemDone,
}

/// The model, service tier, and token counts found at one object path.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Payload {
    /// The model name.
    pub(super) model: Option<String>,
    /// The Codex service tier, when present.
    pub(super) service_tier: Option<String>,
    /// The counts, if a usage object parsed.
    pub(super) usage: Option<TokenUsage>,
    /// Whether a usage or tool usage value at this path failed to parse or merge.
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
    /// Completed search items at the selected output path.
    pub(super) web_searches: u64,
    /// Whether the value exceeded a capture or nesting limit.
    pub(super) over_limit: bool,
}

/// How the JSON value is framed in the answer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    /// A standalone JSON answer.
    Json,
    /// The data of a stream event.
    Event,
}

/// Object paths with a model or usage field.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PayloadScope {
    /// The root object.
    Root,
    /// The top-level message.
    Message,
    /// The top-level response.
    Response,
}

/// Object paths with fields needed for usage.
#[derive(Clone, Copy)]
pub(super) enum Scope {
    /// The root or a provider's nested response payload.
    Payload(PayloadScope),
    /// A Codex output item.
    Item,
    /// The action of a Codex output item.
    Action,
}

/// The path of the next value in the JSON reader.
#[derive(Clone, Copy)]
pub(super) enum Path {
    /// An object with fields of interest.
    Object(Scope),
    /// An array whose direct object elements have fields of interest.
    Array(Scope),
    /// The root event type.
    Event,
    /// The model within a selected object.
    Model(PayloadScope),
    /// The service tier within a Codex response.
    ServiceTier(PayloadScope),
    /// The usage within a selected object.
    Usage(PayloadScope),
    /// The tool usage within a Codex response.
    ToolUsage(PayloadScope),
    /// The type of an output item.
    ItemType,
    /// The type of an output item's action.
    ActionType,
    /// A value to scan for syntax only.
    Skip,
}

impl Scope {
    /// Select a path from a key in this object.
    pub(super) fn key(self, raw: &[u8], agent: Agent, format: Format) -> Path {
        let key = serde_json::from_slice::<String>(raw);
        match (self, key.as_deref()) {
            (Self::Payload(PayloadScope::Root), Ok("type")) => Path::Event,
            (Self::Payload(PayloadScope::Root), Ok("message")) => {
                Path::Object(Self::Payload(PayloadScope::Message))
            }
            (Self::Payload(PayloadScope::Root), Ok("response")) => {
                Path::Object(Self::Payload(PayloadScope::Response))
            }
            (Self::Payload(PayloadScope::Root), Ok("item"))
                if agent == Agent::Codex && format == Format::Event =>
            {
                Path::Object(Self::Item)
            }
            (Self::Payload(PayloadScope::Root), Ok("output"))
                if agent == Agent::Codex && format == Format::Json =>
            {
                Path::Array(Self::Item)
            }
            (Self::Payload(scope), Ok("service_tier"))
                if agent == Agent::Codex && format.response_scope() == scope =>
            {
                Path::ServiceTier(scope)
            }
            (Self::Payload(scope), Ok("tool_usage"))
                if agent == Agent::Codex && format.response_scope() == scope =>
            {
                Path::ToolUsage(scope)
            }
            (Self::Payload(scope), Ok("model")) => Path::Model(scope),
            (Self::Payload(scope), Ok("usage")) => Path::Usage(scope),
            (Self::Item, Ok("type")) => Path::ItemType,
            (Self::Item, Ok("action")) => Path::Object(Self::Action),
            (Self::Action, Ok("type")) => Path::ActionType,
            _ => Path::Skip,
        }
    }
}

impl Format {
    fn response_scope(self) -> PayloadScope {
        match self {
            Self::Json => PayloadScope::Root,
            Self::Event => PayloadScope::Response,
        }
    }
}

/// The two type fields of the current output item, kept until the item closes.
#[derive(Default)]
pub(super) struct OutputItem {
    /// The item reports that it is a web search call.
    pub(super) is_web_search: bool,
    /// The action reports that it is a search.
    pub(super) is_search: bool,
}

impl Value {
    /// Decode a captured value and retain its readable fields.
    pub(super) fn capture(
        &mut self,
        path: Path,
        bytes: &[u8],
        agent: Agent,
        item: &mut OutputItem,
    ) {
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
                    Ok("response.output_item.done") => Some(Event::ResponseItemDone),
                    _ => None,
                };
            }
            Path::Model(scope) => {
                if let Ok(model) = serde_json::from_slice(bytes) {
                    self.payload(scope).model = Some(model);
                }
            }
            Path::ServiceTier(scope) => {
                if let Ok(tier) = serde_json::from_slice(bytes) {
                    self.payload(scope).service_tier = Some(tier);
                }
            }
            Path::ItemType => {
                item.is_web_search = matches!(
                    serde_json::from_slice::<String>(bytes).as_deref(),
                    Ok("web_search_call")
                );
            }
            Path::ActionType => {
                item.is_search = matches!(
                    serde_json::from_slice::<String>(bytes).as_deref(),
                    Ok("search")
                );
            }
            Path::Usage(scope) => {
                let (counts, malformed) = wire::counts(bytes, agent);
                let payload = self.payload(scope);
                payload.bad_usage |= malformed;
                if let Some(counts) = counts {
                    payload.usage.get_or_insert_default().update(counts);
                    self.usage.get_or_insert_default().update(counts);
                }
            }
            Path::Skip | Path::Object(_) | Path::Array(_) | Path::ToolUsage(_) => {}
        }
    }

    /// Mark a usage field with an invalid value or merge result.
    pub(super) fn bad_usage(&mut self, scope: PayloadScope) {
        self.payload(scope).bad_usage = true;
    }

    fn payload(&mut self, scope: PayloadScope) -> &mut Payload {
        match scope {
            PayloadScope::Root => &mut self.root,
            PayloadScope::Message => &mut self.message,
            PayloadScope::Response => &mut self.response,
        }
    }
}
