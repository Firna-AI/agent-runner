//! Mask provider credentials in allowed headers and streaming error bodies.

use aho_corasick::{AhoCorasick, MatchKind};
use axum::body::{Body, BodyDataStream, Bytes};
use axum::http::HeaderValue;
use futures_util::{StreamExt as _, stream};

use crate::logins::{Access, ModelLogin};
use crate::refusal::Refusal;

const REPLACEMENT: &[u8] = b"[redacted]";

pub(crate) struct Mask {
    matches: AhoCorasick,
    replacement: &'static [u8],
}

impl Mask {
    pub(crate) fn new(login: &ModelLogin, access: &Access<'_>) -> Result<Self, Refusal> {
        let mut patterns = vec![access.value().to_owned()];
        if let Some(refresh) = access.refresh_value() {
            patterns.push(refresh.to_owned());
        }
        if login.custom_upstream {
            patterns.push(login.upstream.origin().ascii_serialization());
        }
        for pattern in patterns.clone() {
            if let Ok(quoted) = serde_json::to_string(&pattern) {
                let escaped = &quoted[1..quoted.len() - 1];
                if escaped != pattern {
                    patterns.push(escaped.to_owned());
                }
            }
        }
        let matches = AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .build(patterns)
            .or(Err(Refusal::Upstream))?;
        let replacement = if matches.is_match(REPLACEMENT) {
            b""
        } else {
            REPLACEMENT
        };
        Ok(Self {
            matches,
            replacement,
        })
    }

    pub(crate) fn header(&self, value: &HeaderValue) -> Option<HeaderValue> {
        if !self.matches.is_match(value.as_bytes()) {
            return Some(value.clone());
        }
        let (output, _) = self.consume(value.as_bytes(), value.len());
        HeaderValue::from_bytes(&output).ok()
    }

    pub(crate) fn body(self, body: Body) -> Body {
        let input = MaskedBody {
            input: body.into_data_stream(),
            tail: Vec::new(),
            mask: self,
        };
        Body::from_stream(stream::try_unfold(input, MaskedBody::next))
    }

    fn consume(&self, bytes: &[u8], through: usize) -> (Vec<u8>, usize) {
        let mut output = Vec::with_capacity(through);
        let mut cursor = 0;
        for found in self
            .matches
            .find_iter(bytes)
            .take_while(|found| found.start() < through)
        {
            output.extend_from_slice(&bytes[cursor..found.start()]);
            output.extend_from_slice(self.replacement);
            cursor = found.end();
        }
        let consumed = cursor.max(through);
        output.extend_from_slice(&bytes[cursor..consumed]);
        (output, consumed)
    }
}

struct MaskedBody {
    input: BodyDataStream,
    tail: Vec<u8>,
    mask: Mask,
}

impl MaskedBody {
    async fn next(mut self) -> Result<Option<(Bytes, Self)>, axum::Error> {
        loop {
            let through = match self.input.next().await {
                Some(chunk) => {
                    self.tail.extend_from_slice(&chunk?);
                    self.tail
                        .len()
                        .saturating_sub(self.mask.matches.max_pattern_len() - 1)
                }
                None if self.tail.is_empty() => return Ok(None),
                None => self.tail.len(),
            };
            let (output, consumed) = self.mask.consume(&self.tail, through);
            self.tail.drain(..consumed);
            if !output.is_empty() {
                return Ok(Some((Bytes::from(output), self)));
            }
        }
    }
}
