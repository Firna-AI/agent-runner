//! Decode bounded usage objects with the provider's token semantics.

use runner_protocol::turns::Agent;
use serde::Deserialize;
use serde::de::IgnoredAny;

use super::TokenUsage;

#[derive(Default, Deserialize)]
#[serde(default)]
struct MessageUsage {
    input_tokens: Reported<u64>,
    output_tokens: Reported<u64>,
    cache_read_input_tokens: Reported<u64>,
    cache_creation_input_tokens: Reported<u64>,
    cache_creation: Reported<CacheCreation>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CacheCreation {
    Object {
        #[serde(default)]
        ephemeral_1h_input_tokens: Reported<u64>,
    },
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ResponseUsage {
    input_tokens: Reported<u64>,
    output_tokens: Reported<u64>,
    input_tokens_details: Reported<InputDetails>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum InputDetails {
    Object {
        #[serde(default)]
        cached_tokens: Reported<u64>,
        #[serde(default)]
        cache_write_tokens: Reported<u64>,
    },
}

/// Decode well-typed fields independently so a malformed field cannot hide its siblings.
#[derive(Default, Deserialize)]
#[serde(untagged)]
enum Reported<T> {
    Value(T),
    #[default]
    Missing,
    Invalid(IgnoredAny),
}

impl<T> Reported<T> {
    fn read(self, malformed: &mut bool) -> Option<T> {
        match self {
            Self::Value(value) => Some(value),
            Self::Missing => None,
            Self::Invalid(IgnoredAny) => {
                *malformed = true;
                None
            }
        }
    }
}

/// Map a captured usage object to the counts and whether any count was malformed.
pub(super) fn counts(bytes: &[u8], agent: Agent) -> Option<(TokenUsage, bool)> {
    let mut malformed = false;
    let counts = match agent {
        Agent::Claude => {
            let usage: MessageUsage = serde_json::from_slice(bytes).ok()?;
            TokenUsage {
                input: usage.input_tokens.read(&mut malformed),
                output: usage.output_tokens.read(&mut malformed),
                cache_read: usage.cache_read_input_tokens.read(&mut malformed),
                cache_write: usage.cache_creation_input_tokens.read(&mut malformed),
                cache_write_1h: usage.cache_creation.read(&mut malformed).and_then(
                    |CacheCreation::Object {
                         ephemeral_1h_input_tokens,
                     }| { ephemeral_1h_input_tokens.read(&mut malformed) },
                ),
            }
        }
        Agent::Codex => {
            let usage: ResponseUsage = serde_json::from_slice(bytes).ok()?;
            let (cache_read, cache_write) = usage
                .input_tokens_details
                .read(&mut malformed)
                .map(
                    |InputDetails::Object {
                         cached_tokens,
                         cache_write_tokens,
                     }| {
                        (
                            cached_tokens.read(&mut malformed),
                            cache_write_tokens.read(&mut malformed),
                        )
                    },
                )
                .unwrap_or_default();
            TokenUsage {
                input: usage.input_tokens.read(&mut malformed),
                output: usage.output_tokens.read(&mut malformed),
                cache_read,
                cache_write,
                cache_write_1h: None,
            }
        }
    };
    Some((counts, malformed))
}

impl TokenUsage {
    /// Replace only the counts present in a later report of the same answer.
    pub(super) fn update(&mut self, later: Self) {
        self.input = later.input.or(self.input);
        self.output = later.output.or(self.output);
        self.cache_read = later.cache_read.or(self.cache_read);
        self.cache_write = later.cache_write.or(self.cache_write);
        self.cache_write_1h = later.cache_write_1h.or(self.cache_write_1h);
    }
}
