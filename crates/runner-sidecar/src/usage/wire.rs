//! Decode bounded usage objects with the provider's token semantics.

use runner_protocol::turns::Agent;
use serde::Deserialize;

use super::TokenUsage;
use super::json_lex::split_value;

/// Six-byte Unicode escapes for the longest recognized key, plus quotes.
const MAX_KEY_BYTES: usize = 6 * "cache_creation_input_tokens".len() + 2;

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum Key {
    InputTokens,
    OutputTokens,
    CacheReadInputTokens,
    CacheCreationInputTokens,
    CacheCreation,
    #[serde(rename = "ephemeral_1h_input_tokens")]
    Ephemeral1hInputTokens,
    InputTokensDetails,
    CachedTokens,
    CacheWriteTokens,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy)]
enum Object {
    Usage,
    Details,
}

#[derive(Clone, Copy)]
enum Field {
    Input,
    Output,
    CacheRead,
    CacheWrite,
    CacheWrite1h,
    Details,
    Ignore,
}

struct UsageReader {
    agent: Agent,
    tokens: TokenUsage,
    malformed: bool,
}

/// Decode all readable counts from a complete or cut usage object.
pub(super) fn counts(bytes: &[u8], agent: Agent) -> (Option<TokenUsage>, bool) {
    let mut reader = UsageReader {
        agent,
        tokens: TokenUsage::default(),
        malformed: false,
    };
    let closed = reader.object(bytes, Object::Usage).is_some();
    let tokens = (closed || reader.tokens != TokenUsage::default()).then_some(reader.tokens);
    (tokens, reader.malformed)
}

impl UsageReader {
    /// Read members in order, including the finished members of a cut details object.
    fn object<'a>(&mut self, bytes: &'a [u8], object: Object) -> Option<&'a [u8]> {
        let mut input = bytes.strip_prefix(b"{")?.trim_ascii_start();
        if let Some(rest) = input.strip_prefix(b"}") {
            return Some(rest);
        }
        while input.starts_with(b"\"") {
            let (key, rest) = split_value(input)?;
            let field = self.field(object, key);
            let input_value = rest
                .trim_ascii_start()
                .strip_prefix(b":")?
                .trim_ascii_start();
            let (value, rest) = if matches!(field, Field::Details) && input_value.starts_with(b"{")
            {
                (None, self.object(input_value, Object::Details)?)
            } else {
                let (value, rest) = split_value(input_value)?;
                (Some(value), rest)
            };
            let (&separator, rest) = rest.trim_ascii_start().split_first()?;
            if !matches!(separator, b',' | b'}') {
                return None;
            }
            if let Some(value) = value {
                self.record(field, value);
            }
            if separator == b'}' {
                return Some(rest);
            }
            input = rest.trim_ascii_start();
        }
        None
    }

    fn field(&mut self, object: Object, key: &[u8]) -> Field {
        if key.len() > MAX_KEY_BYTES {
            return Field::Ignore;
        }
        let Ok(key) = serde_json::from_slice::<Key>(key) else {
            self.malformed = true;
            return Field::Ignore;
        };
        match (self.agent, object, key) {
            (_, Object::Usage, Key::InputTokens) => Field::Input,
            (_, Object::Usage, Key::OutputTokens) => Field::Output,
            (Agent::Claude, Object::Usage, Key::CacheReadInputTokens)
            | (Agent::Codex, Object::Details, Key::CachedTokens) => Field::CacheRead,
            (Agent::Claude, Object::Usage, Key::CacheCreationInputTokens)
            | (Agent::Codex, Object::Details, Key::CacheWriteTokens) => Field::CacheWrite,
            (Agent::Claude, Object::Details, Key::Ephemeral1hInputTokens) => Field::CacheWrite1h,
            (Agent::Claude, Object::Usage, Key::CacheCreation)
            | (Agent::Codex, Object::Usage, Key::InputTokensDetails) => Field::Details,
            _ => Field::Ignore,
        }
    }

    fn record(&mut self, field: Field, value: &[u8]) {
        if value == b"null" {
            return;
        }
        let count = match field {
            Field::Input => &mut self.tokens.input,
            Field::Output => &mut self.tokens.output,
            Field::CacheRead => &mut self.tokens.cache_read,
            Field::CacheWrite => &mut self.tokens.cache_write,
            Field::CacheWrite1h => &mut self.tokens.cache_write_1h,
            Field::Details => {
                self.malformed = true;
                return;
            }
            Field::Ignore => return,
        };
        if matches!(value.first(), Some(b'-' | b'0'..=b'9'))
            && let Ok(value) = serde_json::from_slice::<u64>(value)
        {
            *count = Some(value);
        } else {
            self.malformed = true;
        }
    }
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
