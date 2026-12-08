//! Interpret the usage and completion signals of one model answer.

use axum::http::{HeaderMap, header};
use runner_protocol::turns::Agent;

use crate::account;

use super::fields::{Event, Format, Value};
use super::json::JsonReader;
use super::sse::SseReader;
use super::{ModelUsage, TokenUsage};

/// A reader and the usage collected from the answer so far.
pub(super) struct Answer {
    agent: Agent,
    reader: Reader,
    summary: Summary,
}

enum Reader {
    Unreadable,
    Json(JsonReader),
    Events(SseReader),
}

#[derive(Default)]
struct Summary {
    model: Option<String>,
    tokens: Option<TokenUsage>,
    service_tier: Option<String>,
    web_searches: u64,
    claude: ClaudePhase,
    finished: bool,
    malformed: bool,
}

#[derive(Default)]
enum ClaudePhase {
    #[default]
    Start,
    Delta,
    Stop,
}

impl Answer {
    /// Choose a reader from the upstream response headers.
    pub(super) fn new(agent: Agent, headers: &HeaderMap) -> Self {
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| {
                value
                    .split_once(';')
                    .map_or(value, |(media, _)| media)
                    .trim()
            });
        let reader = match content_type.filter(|_| !account::encoded(headers)) {
            Some(media) if media.eq_ignore_ascii_case("text/event-stream") => {
                Reader::Events(SseReader::new(agent))
            }
            Some(media) if media.eq_ignore_ascii_case("application/json") => {
                Reader::Json(JsonReader::new(agent, Format::Json))
            }
            _ => Reader::Unreadable,
        };
        Self {
            agent,
            reader,
            summary: Summary::default(),
        }
    }

    /// Observe the bytes of the next data frame.
    pub(super) fn observe(&mut self, bytes: &[u8]) {
        match &mut self.reader {
            Reader::Json(reader) => reader.feed(bytes),
            Reader::Events(reader) => {
                reader.feed(bytes, |value| self.summary.event(self.agent, value, true));
            }
            Reader::Unreadable => {}
        }
    }

    /// Add the collected values to the record, including the completeness of the body.
    pub(super) fn finish(mut self, record: &mut ModelUsage, ended: bool) {
        let readable = !matches!(self.reader, Reader::Unreadable);
        let objects = match self.reader {
            Reader::Unreadable => Default::default(),
            Reader::Json(reader) => {
                let (value, objects) = reader.finish();
                self.summary.finished = value.valid;
                self.summary.malformed = value.over_limit || value.root.bad_usage;
                self.summary.tokens = value.root.usage;
                self.summary.model = value.root.model;
                self.summary.service_tier = value.root.service_tier;
                self.summary.web_searches = value.web_searches;
                objects
            }
            Reader::Events(reader) => {
                let (last, objects) = reader.finish();
                if let Some(value) = last {
                    self.summary.event(self.agent, value, false);
                }
                objects
            }
        };
        record.provider_usage = objects.usage.into_raw();
        record.provider_tool_usage = objects.tool_usage.into_raw();
        record.model = self.summary.model;
        record.tokens = self.summary.tokens.unwrap_or_default();
        record.service_tier = self.summary.service_tier;
        record.web_searches =
            (readable && self.agent == Agent::Codex).then_some(self.summary.web_searches);
        record.partial = !ended
            || !self.summary.finished
            || self.summary.tokens.is_none()
            || self.summary.malformed;
    }
}

impl Summary {
    fn event(&mut self, agent: Agent, value: Value, delimited: bool) {
        let decoded = delimited && value.valid;
        self.malformed |= !decoded
            || value.over_limit
            || value.root.bad_usage
            || value.message.bad_usage
            || value.response.bad_usage;
        let has_usage = decoded && value.usage.is_some();
        if let Some(counts) = value.usage {
            self.tokens.get_or_insert_default().update(counts);
        }
        match (agent, value.event) {
            (Agent::Claude, Some(Event::MessageStart)) => {
                if has_usage && matches!(self.claude, ClaudePhase::Start) {
                    self.claude = ClaudePhase::Delta;
                }
                self.add_model(value.message.model);
            }
            (Agent::Claude, Some(Event::MessageDelta))
                if has_usage && matches!(self.claude, ClaudePhase::Delta) =>
            {
                self.claude = ClaudePhase::Stop;
            }
            (Agent::Claude, Some(Event::MessageStop)) => {
                self.finished |= decoded && matches!(self.claude, ClaudePhase::Stop);
            }
            (Agent::Claude, Some(Event::Error)) => self.malformed = true,
            (Agent::Codex, Some(event @ (Event::ResponseModel | Event::ResponseTerminal))) => {
                self.finished |= event == Event::ResponseTerminal && has_usage;
                self.add_model(value.response.model);
                if value.response.service_tier.is_some() {
                    self.service_tier = value.response.service_tier;
                }
            }
            (Agent::Codex, Some(Event::ResponseItemDone)) => {
                self.web_searches = self.web_searches.saturating_add(value.web_searches);
            }
            _ => {}
        }
    }

    fn add_model(&mut self, model: Option<String>) {
        if model.is_some() {
            self.model = model;
        }
    }
}

#[cfg(test)]
#[path = "_tests_/answer_reader.rs"]
mod answer_reader;

#[cfg(test)]
#[path = "_tests_/answer_tests.rs"]
mod answer_tests;

#[cfg(test)]
#[path = "_tests_/json_answer_tests.rs"]
mod json_answer_tests;

#[cfg(test)]
#[path = "_tests_/provider_tests.rs"]
mod provider_tests;

#[cfg(test)]
#[path = "_tests_/tool_usage_tests.rs"]
mod tool_usage_tests;
