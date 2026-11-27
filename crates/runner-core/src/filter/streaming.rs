//! Hold unfinished matching text separately for each logical provider reply.

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::MessageId;
use runner_protocol::turn_events::{AssistantDelta, TurnContext};

use crate::error::Error;

use super::fields;
use super::text::{Pattern, filter};

#[derive(Default)]
pub(super) struct Sanitizer {
    pub(super) patterns: Vec<Pattern>,
    held: Vec<Held>,
}

struct Held {
    turn: TurnContext,
    reply: MessageId,
    text: String,
    released: Vec<String>,
}

impl Sanitizer {
    pub(super) fn accept(&mut self, mut event: Event) -> Result<Vec<Event>, Error> {
        let mut events = Vec::new();
        match &mut event {
            Event::Builtin(BuiltinEvent::AssistantDelta(delta)) => {
                return Ok(self.delta(delta.clone(), false).into_iter().collect());
            }
            Event::Builtin(BuiltinEvent::AssistantCompleted(reply)) => {
                self.flush(&reply.turn, Some(&reply.message_id), &mut events);
                let raw = std::mem::take(&mut reply.text);
                reply.text = filter(&raw, true, &self.patterns, &[]).shown;
                if let Some(held) = self
                    .held
                    .iter_mut()
                    .find(|held| held.turn == reply.turn && held.reply == reply.message_id)
                {
                    retain_suffix(&self.patterns, &mut held.released, &raw);
                } else {
                    let mut released = Vec::new();
                    retain_suffix(&self.patterns, &mut released, &raw);
                    if !released.is_empty() {
                        self.held.push(Held {
                            turn: reply.turn.clone(),
                            reply: reply.message_id.clone(),
                            text: String::new(),
                            released,
                        });
                    }
                }
            }
            Event::Builtin(BuiltinEvent::TurnCompleted(end)) => {
                self.flush(&end.turn, None, &mut events)
            }
            Event::Builtin(BuiltinEvent::TurnFailed(end)) => {
                self.flush(&end.turn, None, &mut events)
            }
            _ => {}
        }
        fields::clean(&mut event, &|text| {
            filter(text, true, &self.patterns, &[]).shown
        })?;
        events.push(event);
        Ok(events)
    }

    fn delta(&mut self, mut delta: AssistantDelta, final_text: bool) -> Option<Event> {
        let index = self
            .held
            .iter()
            .position(|held| held.turn == delta.turn && held.reply == delta.message_id);
        let mut prior = index.map_or_else(
            || Held {
                turn: delta.turn.clone(),
                reply: delta.message_id.clone(),
                text: String::new(),
                released: Vec::new(),
            },
            |index| self.held.remove(index),
        );
        prior.text.push_str(&delta.text);
        let masked = filter(&prior.text, final_text, &self.patterns, &prior.released);
        let raw = &prior.text[..prior.text.len() - masked.held.len()];
        let mut released = Vec::new();
        for prefix in &prior.released {
            retain_suffix(&self.patterns, &mut released, &(prefix.clone() + raw));
        }
        retain_suffix(&self.patterns, &mut released, raw);
        prior.text = masked.held;
        prior.released = released;
        if !prior.text.is_empty() || !prior.released.is_empty() {
            self.held.insert(index.unwrap_or(self.held.len()), prior);
        }
        delta.text = masked.shown;
        (!delta.text.is_empty()).then_some(Event::Builtin(BuiltinEvent::AssistantDelta(delta)))
    }

    fn flush(&mut self, turn: &TurnContext, reply: Option<&MessageId>, events: &mut Vec<Event>) {
        let keys: Vec<_> = self
            .held
            .iter()
            .filter(|held| {
                held.turn == *turn
                    && reply.is_none_or(|id| id == &held.reply)
                    && !held.text.is_empty()
            })
            .map(|held| held.reply.clone())
            .collect();
        for message_id in keys {
            events.extend(self.delta(
                AssistantDelta {
                    turn: turn.clone(),
                    message_id,
                    text: String::new(),
                },
                true,
            ));
        }
    }
}

fn retain_suffix(patterns: &[Pattern], retained: &mut Vec<String>, value: &str) {
    let suffix = filter(value, false, patterns, &[]).held;
    if !suffix.is_empty() && !retained.contains(&suffix) {
        retained.push(suffix);
    }
}
