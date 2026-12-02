//! Interpret the usage and completion signals of one model answer.

use axum::http::{HeaderMap, header};
use runner_protocol::turns::Agent;

use crate::account;

use super::fields::{Event, Payload, Value};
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
    finished: bool,
    malformed: bool,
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
                Reader::Json(JsonReader::new(agent))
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
                reader.feed(bytes, |value| self.summary.event(self.agent, value));
            }
            Reader::Unreadable => {}
        }
    }

    /// Add the collected values to the record, including the completeness of the body.
    pub(super) fn finish(mut self, record: &mut ModelUsage, ended: bool) {
        if let Reader::Json(reader) = self.reader {
            let value = reader.finish();
            self.summary.finished = value.valid;
            self.summary.malformed = value.over_limit;
            self.summary.add(value.root);
        }
        record.model = self.summary.model;
        record.tokens = self.summary.tokens.unwrap_or_default();
        record.partial = !ended
            || !self.summary.finished
            || self.summary.tokens.is_none()
            || self.summary.malformed;
    }
}

impl Summary {
    fn event(&mut self, agent: Agent, value: Value) {
        self.malformed |= value.over_limit;
        match (agent, value.event) {
            (Agent::Claude, Some(Event::MessageStart)) => {
                self.malformed |= !value.valid;
                self.add(value.message);
            }
            (Agent::Claude, Some(Event::MessageDelta)) => {
                self.malformed |= !value.valid;
                self.add_usage(&value.root);
            }
            (Agent::Claude, Some(Event::MessageStop)) => self.finished |= value.valid,
            (Agent::Claude, Some(Event::Error)) => self.malformed = true,
            (Agent::Codex, Some(Event::ResponseModel)) => {
                self.malformed |= !value.valid;
                self.add_model(value.response.model);
            }
            (Agent::Codex, Some(Event::ResponseTerminal)) => {
                self.finished |= value.valid && value.response.usage.is_some();
                self.malformed |= !value.valid;
                self.add(value.response);
            }
            _ => {}
        }
    }

    fn add(&mut self, payload: Payload) {
        self.add_usage(&payload);
        self.add_model(payload.model);
    }

    fn add_usage(&mut self, payload: &Payload) {
        self.malformed |= payload.bad_usage;
        if let Some(counts) = payload.usage {
            self.tokens.get_or_insert_default().update(counts);
        }
    }

    fn add_model(&mut self, model: Option<String>) {
        if model.is_some() {
            self.model = model;
        }
    }
}

#[cfg(test)]
#[path = "_tests_/answer_tests.rs"]
mod answer_tests;
